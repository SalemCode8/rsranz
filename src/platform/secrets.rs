use std::cell::RefCell;
use std::collections::HashMap;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use glib::variant::{FromVariant, ObjectPath};
use gtk::gio::prelude::*;
use gtk::{gio, glib};
use thiserror::Error;

const STORE: &str = "org.freedesktop.secrets";
const STORE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// Stands for "nothing" where a path is expected.
const NO_PATH: &str = "/";

/// The password store of the desktop, such as GNOME Keyring or KWallet.
pub struct SecretStore {
    bus: gio::DBusConnection,
    session: ObjectPath,
}

#[derive(Debug, Error)]
pub enum SecretError {
    #[error(
        "Switchboard keeps keys only in a password store, such as GNOME Keyring, KWallet or \
         KeePassXC, and none is running."
    )]
    NoStore,
    #[error("The password store is locked.")]
    Locked,
    #[error("The password store sent an unexpected answer.")]
    Unexpected,
    #[error("The password store refused: {0}")]
    Refused(glib::Error),
}

/// Ends when it is dropped. A window of the store stays: GNOME Keyring keeps it on the screen even after
/// `Dismiss`, and then the password that the user enters there is lost.
struct Subscription(gio::DBusConnection, Option<gio::SignalSubscriptionId>);

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(id) = self.1.take() {
            self.0.signal_unsubscribe(id);
        }
    }
}

fn read<T: FromVariant>(answer: &glib::Variant) -> Result<T, SecretError> {
    answer.get().ok_or(SecretError::Unexpected)
}

/// No `xdg:schema`: a locked GNOME Keyring does not find secrets that have one.
fn attributes(key: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", "org.switchboard.native"), ("key", key)])
}

async fn call(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    args: &glib::Variant,
) -> Result<glib::Variant, SecretError> {
    let flags = gio::DBusCallFlags::NONE;
    let answer = bus.call_future(Some(STORE), path, interface, method, Some(args), None, flags, -1);
    answer.await.map_err(SecretError::Refused)
}

impl SecretStore {
    pub async fn open(bus: Option<gio::DBusConnection>) -> Result<Self, SecretError> {
        let bus = bus.ok_or(SecretError::NoStore)?;
        // Encrypting on the way to the store protects nothing: every program of the user can ask it.
        let args = ("plain", "".to_variant()).to_variant();
        // This also starts the store.
        let answer = call(&bus, STORE_PATH, SERVICE, "OpenSession", &args).await;
        let answer = answer.map_err(|_| SecretError::NoStore)?;
        let (_, session) = read::<(glib::Variant, ObjectPath)>(&answer)?;
        Ok(Self { bus, session })
    }

    /// With `ask` the desktop can ask the user to unlock the store. Only for what the user started.
    pub async fn load(&self, key: &str, ask: bool) -> Result<Option<String>, SecretError> {
        let found = self.find(key, ask).await?;
        let Some(item) = found.first() else {
            return Ok(None);
        };
        let answer = call(&self.bus, item, ITEM, "GetSecret", &(&self.session,).to_variant()).await?;
        type Secret = (ObjectPath, Vec<u8>, Vec<u8>, String);
        let ((_, _, secret, _),) = read::<(Secret,)>(&answer)?;
        String::from_utf8(secret).map(Some).map_err(|_| SecretError::Unexpected)
    }

    /// Replaces the secret that has the same key. `label` is what the user sees in the store.
    pub async fn save(&self, key: &str, label: &str, secret: &str) -> Result<(), SecretError> {
        let collection = match self.default_collection().await? {
            Some(collection) if self.is_locked(&collection).await? => {
                self.unlock(vec![collection.clone()]).await?;
                collection
            }
            Some(collection) => collection,
            None => self.create_collection().await?,
        };
        let properties = glib::VariantDict::new(None);
        properties.insert(&format!("{ITEM}.Label"), label);
        properties.insert(&format!("{ITEM}.Attributes"), attributes(key).to_variant());
        let secret = (&self.session, Vec::<u8>::new(), secret.as_bytes(), "text/plain");
        let args = [properties.end(), secret.to_variant(), true.to_variant()];
        let args = glib::Variant::tuple_from_iter(args);
        let answer = call(&self.bus, &collection, COLLECTION, "CreateItem", &args).await?;
        let (_, prompt) = read::<(ObjectPath, ObjectPath)>(&answer)?;
        self.ask(&prompt).await.map(drop)
    }

    pub async fn delete(&self, key: &str) -> Result<(), SecretError> {
        for item in self.find(key, true).await? {
            let answer = call(&self.bus, &item, ITEM, "Delete", &().to_variant()).await?;
            self.ask(&read::<(ObjectPath,)>(&answer)?.0).await?;
        }
        Ok(())
    }

    async fn search(&self, key: &str) -> Result<[Vec<ObjectPath>; 2], SecretError> {
        let args = (attributes(key),).to_variant();
        let answer = call(&self.bus, STORE_PATH, SERVICE, "SearchItems", &args).await?;
        let (unlocked, locked) = read(&answer)?;
        Ok([unlocked, locked])
    }

    async fn find(&self, key: &str, ask: bool) -> Result<Vec<ObjectPath>, SecretError> {
        let [found, mut locked] = self.search(key).await?;
        if !found.is_empty() {
            return Ok(found);
        }
        // A store can keep to itself that there is something in a locked collection.
        if let Some(collection) = self.default_collection().await? {
            if self.is_locked(&collection).await? {
                locked.push(collection);
            }
        }
        if locked.is_empty() {
            return Ok(found);
        }
        if !ask {
            return Err(SecretError::Locked);
        }
        self.unlock(locked).await?;
        let [found, _] = self.search(key).await?;
        Ok(found)
    }

    async fn default_collection(&self) -> Result<Option<ObjectPath>, SecretError> {
        let args = ("default",).to_variant();
        let answer = call(&self.bus, STORE_PATH, SERVICE, "ReadAlias", &args).await?;
        let (collection,) = read::<(ObjectPath,)>(&answer)?;
        Ok(Some(collection).filter(|collection| &**collection != NO_PATH))
    }

    /// The user chooses its password.
    async fn create_collection(&self) -> Result<ObjectPath, SecretError> {
        let properties = glib::VariantDict::new(None);
        properties.insert(&format!("{COLLECTION}.Label"), "Default keyring");
        let args = glib::Variant::tuple_from_iter([properties.end(), "default".to_variant()]);
        let answer = call(&self.bus, STORE_PATH, SERVICE, "CreateCollection", &args).await?;
        let (collection, prompt) = read::<(ObjectPath, ObjectPath)>(&answer)?;
        match self.ask(&prompt).await? {
            Some(created) => read(&created),
            None => Ok(collection),
        }
    }

    async fn is_locked(&self, collection: &str) -> Result<bool, SecretError> {
        let args = (COLLECTION, "Locked").to_variant();
        let properties = "org.freedesktop.DBus.Properties";
        let answer = call(&self.bus, collection, properties, "Get", &args).await?;
        read(&read::<(glib::Variant,)>(&answer)?.0)
    }

    async fn unlock(&self, paths: Vec<ObjectPath>) -> Result<(), SecretError> {
        let answer = call(&self.bus, STORE_PATH, SERVICE, "Unlock", &(paths,).to_variant()).await?;
        let (_, prompt) = read::<(Vec<ObjectPath>, ObjectPath)>(&answer)?;
        self.ask(&prompt).await.map(drop)
    }

    /// Lets the store ask the user, if it wants to, and returns what it did after that.
    async fn ask(&self, prompt: &ObjectPath) -> Result<Option<glib::Variant>, SecretError> {
        if &**prompt == NO_PATH {
            return Ok(None);
        }
        let state = Rc::new(RefCell::new((None::<glib::Variant>, None::<Waker>)));
        let completed = {
            let state = Rc::clone(&state);
            move |_: &gio::DBusConnection, _: &str, _: &str, _: &str, _: &str, args: &glib::Variant| {
                let mut state = state.borrow_mut();
                state.0 = Some(args.clone());
                if let Some(waker) = state.1.take() {
                    waker.wake();
                }
            }
        };
        let flags = gio::DBusSignalFlags::NONE;
        let (signal, path) = (Some("Completed"), Some(&**prompt));
        let id =
            self.bus.signal_subscribe(Some(STORE), Some(PROMPT), signal, path, None, flags, completed);
        let _subscription = Subscription(self.bus.clone(), Some(id));
        call(&self.bus, prompt, PROMPT, "Prompt", &("",).to_variant()).await?;
        // shortcut: waits forever if the store ends meanwhile, watch its name if that happens.
        let answer = poll_fn(|context| {
            let mut state = state.borrow_mut();
            state.1 = Some(context.waker().clone());
            state.0.take().map_or(Poll::Pending, Poll::Ready)
        });
        let (is_dismissed, result) = read::<(bool, glib::Variant)>(&answer.await)?;
        if is_dismissed {
            return Err(SecretError::Locked);
        }
        Ok(Some(result))
    }
}

impl Drop for SecretStore {
    fn drop(&mut self) {
        let (interface, flags) = ("org.freedesktop.Secret.Session", gio::DBusCallFlags::NONE);
        let none = gio::Cancellable::NONE;
        let path = &self.session;
        self.bus.call(Some(STORE), path, interface, "Close", None, None, flags, -1, none, |_| {});
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use super::*;

    fn run<T>(future: impl Future<Output = T>) -> T {
        let context = glib::MainContext::new();
        context.with_thread_default(|| context.block_on(future)).unwrap()
    }

    /// The ignored tests change the password store. Each needs its own `dbus-run-session` with a
    /// scratch `HOME` and `XDG_RUNTIME_DIR`, and there an unlocked default collection.
    async fn scratch_store() -> Result<SecretStore, SecretError> {
        assert!(std::env::var_os("SWITCHBOARD_SCRATCH_KEYRING").is_some(), "not a scratch session");
        let bus = gio::bus_get_future(gio::BusType::Session).await.unwrap();
        SecretStore::open(Some(bus)).await
    }

    #[test]
    fn without_a_bus_there_is_no_store() {
        assert!(matches!(run(SecretStore::open(None)), Err(SecretError::NoStore)));
    }

    #[test]
    #[ignore = "changes the password store"]
    fn a_bus_without_a_store_says_so() {
        assert!(matches!(run(scratch_store()), Err(SecretError::NoStore)));
    }

    #[test]
    #[ignore = "changes the password store"]
    fn a_secret_is_saved_replaced_loaded_and_deleted() {
        run(async {
            let store = scratch_store().await.unwrap();
            let (one, two) = ("translate:https://a.test", "translate:https://b.test");
            assert_eq!(store.load(one, false).await.unwrap(), None);
            store.save(one, "Test", "first").await.unwrap();
            store.save(two, "Test", "other").await.unwrap();
            store.save(one, "Test", "sëcond").await.unwrap();
            assert_eq!(store.load(one, false).await.unwrap().as_deref(), Some("sëcond"));
            assert_eq!(store.find(one, false).await.unwrap().len(), 1);
            store.delete(one).await.unwrap();
            assert_eq!(store.load(one, false).await.unwrap(), None);
            store.delete(one).await.unwrap();
            assert_eq!(store.load(two, false).await.unwrap().as_deref(), Some("other"));
        });
    }

    #[test]
    #[ignore = "changes the password store"]
    fn a_locked_store_is_not_an_empty_one() {
        run(async {
            let store = scratch_store().await.unwrap();
            store.save("known", "Test", "first").await.unwrap();
            let collection = store.default_collection().await.unwrap().unwrap();
            let paths = (vec![collection],).to_variant();
            call(&store.bus, STORE_PATH, SERVICE, "Lock", &paths).await.unwrap();
            for key in ["known", "unknown"] {
                let loaded = store.load(key, false).await;
                assert!(matches!(loaded, Err(SecretError::Locked)), "{key}");
            }
        });
    }
}
