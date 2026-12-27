use std::cell::Cell;
use std::time::Duration;

use glib::translate::IntoGlib;
use gtk::gio::prelude::*;
use gtk::{gio, glib};
use soup::prelude::*;
use thiserror::Error;
use url::Url;

use crate::domain::translation::is_on_this_computer;

const MAX_EARLY_ANSWERS: u32 = 20;

pub struct Request {
    pub method: &'static str,
    pub url: Url,
    pub headers: Vec<(&'static str, String)>,
    /// Its type and its bytes.
    pub body: Option<(&'static str, Vec<u8>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u32,
    pub body: Vec<u8>,
    /// Where the server wants to send the request. Nothing went there.
    pub location: Option<String>,
}

#[derive(Debug, Error)]
pub enum HttpError {
    #[error("The address must start with https://.")]
    NotAllowed,
    #[error("The server did not answer in time.")]
    TimedOut,
    #[error("The answer of the server is too long.")]
    TooLong,
    #[error("The server does not give a proper answer.")]
    Endless,
    #[error("The certificate of the server is not valid, so nothing was sent.")]
    Certificate,
    #[error("Cannot reach the server: {0}")]
    Failed(glib::Error),
}

impl From<glib::Error> for HttpError {
    fn from(error: glib::Error) -> Self {
        if error.matches(gio::TlsError::BadCertificate) {
            return Self::Certificate;
        }
        // Only `exchange` itself does this.
        if error.matches(gio::IOErrorEnum::Cancelled) {
            return Self::Endless;
        }
        Self::Failed(error)
    }
}

/// Dropping the future closes the connection.
pub async fn send(
    request: &Request,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Response, HttpError> {
    let answer = glib::future_with_timeout(timeout, exchange(request, max_bytes)).await;
    answer.unwrap_or(Err(HttpError::TimedOut))
}

async fn exchange(request: &Request, max_bytes: usize) -> Result<Response, HttpError> {
    let is_here = is_on_this_computer(&request.url);
    let scheme = request.url.scheme();
    if scheme != "https" && !(scheme == "http" && is_here) {
        return Err(HttpError::NotAllowed);
    }
    // A new session has no cookies.
    let session = soup::Session::builder().user_agent("Switchboard").build();
    // After a refused login it would send the request again, without its body.
    session.remove_feature_by_type(soup::AuthManager::static_type());
    if is_here {
        session.set_proxy_resolver(gio::ProxyResolver::NONE);
    }
    let message = soup::Message::new(request.method, request.url.as_str())
        .map_err(|_| HttpError::NotAllowed)?;
    // The other server would get the headers too, and with them the key.
    message.set_flags(soup::MessageFlags::NO_REDIRECT);
    if let Some(headers) = message.request_headers() {
        for (name, value) in &request.headers {
            headers.append(name, value);
        }
    }
    if let Some((kind, bytes)) = &request.body {
        message.set_request_body_from_bytes(Some(kind), Some(&glib::Bytes::from(bytes)));
    }
    // Only HTTP/1.1. If a server refuses a request over HTTP/2, soup sends it again at once, without its
    // body, and as often as the server refuses. `connect_network_event` panics if there is no connection yet.
    message.connect_local("network-event", false, |values| {
        if let Ok(connection) = values[2].get::<gio::TlsConnection>() {
            connection.set_advertised_protocols(["http/1.1"]);
        }
        None
    });
    // soup reads these without a pause, in which the time limit could end it.
    let (early_answers, weak) = (Cell::new(0), session.downgrade());
    message.connect_got_informational(move |_| {
        early_answers.set(early_answers.get() + 1);
        if let Some(session) = weak.upgrade().filter(|_| early_answers.get() > MAX_EARLY_ANSWERS) {
            session.abort();
        }
    });

    let priority = glib::Priority::DEFAULT;
    let stream = session.send_future(&message, priority).await?;
    let mut body = Vec::new();
    loop {
        let bytes = stream.read_bytes_future(64 * 1024, priority).await?;
        if bytes.is_empty() {
            break;
        }
        body.extend_from_slice(&bytes);
        if body.len() > max_bytes {
            return Err(HttpError::TooLong);
        }
    }
    let location = message.response_headers().and_then(|headers| headers.one("Location"));
    let status = message.status().into_glib().unsigned_abs();
    Ok(Response { status, body, location: location.map(String::from) })
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::Command;
    use std::sync::mpsc::{channel, Receiver};
    use std::thread;
    use std::time::Instant;

    use super::*;

    const LIMIT: usize = 1024 * 1024;
    const SECOND: Duration = Duration::from_secs(1);

    fn listener() -> (TcpListener, Url) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (listener, Url::parse(&url).unwrap())
    }

    fn read_request(stream: &mut TcpStream) -> String {
        let mut request = Vec::new();
        let mut part = [0; 4096];
        loop {
            let count = stream.read(&mut part).unwrap();
            request.extend_from_slice(&part[..count]);
            let text = String::from_utf8_lossy(&request).to_lowercase();
            let Some(end) = text.find("\r\n\r\n").map(|end| end + 4) else {
                assert_ne!(count, 0);
                continue;
            };
            let length = text.split("content-length: ").nth(1).and_then(|rest| rest.lines().next());
            let length = length.map_or(0, |length| length.parse().unwrap());
            if request.len() >= end + length || count == 0 {
                return String::from_utf8(request).unwrap();
            }
        }
    }

    /// Gives every request the same answer, and passes the requests on.
    fn server(answer: String) -> (Url, Receiver<String>) {
        let (listener, url) = listener();
        let (seen, requests) = channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                if seen.send(read_request(&mut stream)).is_err() {
                    return;
                }
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        (url, requests)
    }

    fn answer(head: &str, body: &str) -> String {
        format!("HTTP/1.1 {head}\r\nContent-Length: {}\r\n\r\n{body}", body.len())
    }

    /// Takes one request and says how long the other side then kept the connection.
    fn silent_server() -> (Url, Receiver<Duration>) {
        let (listener, url) = listener();
        let (done, closed) = channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            let start = Instant::now();
            let _ = stream.read(&mut [0]);
            let _ = done.send(start.elapsed());
        });
        (url, closed)
    }

    fn post(url: &Url) -> Request {
        let headers = vec![("x-api-key", "k1".to_string())];
        let body = Some(("application/json", b"{}".to_vec()));
        Request { method: "POST", url: url.clone(), headers, body }
    }

    fn send_now(request: &Request, timeout: Duration) -> Result<Response, HttpError> {
        let context = glib::MainContext::new();
        let run = || {
            let result = context.block_on(send(request, timeout, LIMIT));
            // As in the app, where the main loop goes on.
            while context.iteration(false) {}
            result
        };
        context.with_thread_default(run).unwrap()
    }

    #[test]
    fn the_answer_comes_back_and_the_request_names_nobody() {
        let (url, requests) = server(answer("200 OK\r\nSet-Cookie: a=1", "Hallo"));
        let request = post(&url);
        for _ in 0..2 {
            let response = send_now(&request, SECOND).unwrap();
            assert_eq!(response, Response { status: 200, body: b"Hallo".to_vec(), location: None });
            let request = requests.recv().unwrap().to_lowercase();
            assert!(request.starts_with("post / http/1.1\r\n") && request.ends_with("\r\n\r\n{}"));
            assert!(request.contains("user-agent: switchboard\r\n"), "{request}");
            assert!(request.contains("content-type: application/json\r\n"));
            assert!(request.contains("x-api-key: k1\r\n"));
            assert!(!request.contains("cookie:") && !request.contains("accept-language"));
        }
    }

    #[test]
    fn a_redirect_sends_nothing_to_the_other_server() {
        let (other, other_url) = listener();
        other.set_nonblocking(true).unwrap();
        for status in [301, 302, 303, 307, 308] {
            let (url, _requests) =
                server(answer(&format!("{status} Moved\r\nLocation: {other_url}"), ""));
            let response = send_now(&post(&url), SECOND).unwrap();
            assert_eq!(response.status, status);
            assert_eq!(response.location.as_deref(), Some(other_url.as_str()));
            assert_eq!(other.accept().unwrap_err().kind(), ErrorKind::WouldBlock, "{status}");
        }
    }

    #[test]
    fn a_proxy_gets_nothing_that_is_for_this_computer() {
        const SERVER: &str = "SWITCHBOARD_TEST_SERVER";
        if let Ok(url) = std::env::var(SERVER) {
            let response = send_now(&post(&Url::parse(&url).unwrap()), SECOND).unwrap();
            assert_eq!(response.body, b"direct");
            return;
        }
        let (url, _requests) = server(answer("200 OK", "direct"));
        let (proxy, _proxy_requests) = server(answer("200 OK", "proxy"));
        // The variable is for the whole process.
        let test = "platform::http::tests::a_proxy_gets_nothing_that_is_for_this_computer";
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(SERVER, url.as_str())
            .env("http_proxy", proxy.as_str())
            .env_remove("no_proxy")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && text.contains("1 passed"), "{text}");
    }

    #[test]
    fn a_refused_login_is_returned_after_one_complete_request() {
        let refused = "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"a\"";
        let (url, requests) = server(answer(refused, "no"));
        let content = "x".repeat(200_000);
        let request = Request {
            method: "PUT",
            url: Url::parse(&url.as_str().replace("http://", "http://me:secret@")).unwrap(),
            headers: vec![("Authorization", "Basic bWU6c2VjcmV0".to_string())],
            body: Some(("text/plain", content.clone().into_bytes())),
        };
        assert_eq!(send_now(&request, SECOND).unwrap().status, 401);
        let requests: Vec<_> = requests.try_iter().collect();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].ends_with(&content));
        assert_eq!(requests[0].to_lowercase().matches("authorization:").count(), 1);
    }

    #[test]
    fn an_answer_is_read_only_up_to_the_limit() {
        let (url, _requests) = server(answer("200 OK", &"x".repeat(LIMIT)));
        assert_eq!(send_now(&post(&url), SECOND).unwrap().body.len(), LIMIT);
        let (url, _requests) = server(answer("200 OK", &"x".repeat(LIMIT + 1)));
        assert!(matches!(send_now(&post(&url), SECOND), Err(HttpError::TooLong)));

        let (listener, url) = listener();
        let (done, sent) = channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            let mut count = 0;
            while stream.write_all(&[b'x'; 65536]).is_ok() {
                count += 65536;
            }
            done.send(count).unwrap();
        });
        assert!(matches!(send_now(&post(&url), 5 * SECOND), Err(HttpError::TooLong)));
        assert!(sent.recv_timeout(2 * SECOND).unwrap() < 20 * LIMIT);
    }

    #[test]
    fn a_slow_server_is_left_after_the_time_limit() {
        let (url, closed) = silent_server();
        let result = send_now(&post(&url), SECOND / 5);
        assert!(matches!(result, Err(HttpError::TimedOut)));
        assert!(closed.recv_timeout(2 * SECOND).unwrap() < SECOND);
    }

    #[test]
    fn only_http_1_is_offered_to_a_server() {
        let (listener, url) = listener();
        let hello = thread::spawn(move || {
            let mut hello = [0; 8192];
            let count = listener.accept().unwrap().0.read(&mut hello).unwrap();
            hello[..count].to_vec()
        });
        let url = Url::parse(&url.as_str().replace("http:", "https:")).unwrap();
        assert!(send_now(&post(&url), SECOND).is_err());
        // The length of the list, then of its only entry.
        let offer = b"\x00\x09\x08http/1.1";
        assert!(hello.join().unwrap().windows(offer.len()).any(|part| part == offer));
    }

    #[test]
    fn a_server_cannot_hold_the_app_with_endless_early_answers() {
        const EARLY: &str = "HTTP/1.1 103 Early Hints\r\n\r\n";
        let (url, _requests) = server(EARLY.repeat(3) + &answer("200 OK", "Hallo"));
        assert_eq!(send_now(&post(&url), SECOND).unwrap().body, b"Hallo");

        let (listener, url) = listener();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            let (start, early) = (Instant::now(), EARLY.repeat(1000));
            while start.elapsed() < 4 * SECOND && stream.write_all(early.as_bytes()).is_ok() {}
        });
        let start = Instant::now();
        assert!(matches!(send_now(&post(&url), SECOND), Err(HttpError::Endless)));
        assert!(start.elapsed() < SECOND);
    }

    #[test]
    fn cancelling_closes_the_connection() {
        let (url, closed) = silent_server();
        let context = glib::MainContext::new();
        let request = post(&url);
        context
            .with_thread_default(|| {
                let job = context.spawn_local(async move { send(&request, 60 * SECOND, LIMIT).await });
                context.block_on(glib::timeout_future(SECOND / 5));
                assert!(closed.try_recv().is_err());
                job.abort();
                drop(job);
                context.block_on(glib::timeout_future(SECOND / 5));
            })
            .unwrap();
        assert!(closed.recv_timeout(2 * SECOND).unwrap() < SECOND);
    }

    #[test]
    fn nothing_leaves_this_computer_without_encryption() {
        for url in ["http://192.0.2.1/", "http://localhost.evil.test/", "ftp://localhost/"] {
            let result = send_now(&post(&Url::parse(url).unwrap()), SECOND);
            assert!(matches!(result, Err(HttpError::NotAllowed)), "{url}");
        }
    }

    #[test]
    fn a_missing_server_is_an_error() {
        let (listener, url) = listener();
        drop(listener);
        assert!(matches!(send_now(&post(&url), SECOND), Err(HttpError::Failed(_))));
    }
}
