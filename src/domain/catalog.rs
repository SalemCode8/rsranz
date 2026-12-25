use super::types::ServicePreset;

pub const SERVICE_CATALOG: &[ServicePreset] = &[
    ServicePreset {
        id: "whatsapp",
        name: "WhatsApp Web",
        url: "https://web.whatsapp.com",
        color: "#1F9D55",
        initials: "WA",
        custom: false,
    },
    ServicePreset {
        id: "slack",
        name: "Slack",
        url: "https://app.slack.com/client",
        color: "#611F69",
        initials: "SL",
        custom: false,
    },
    ServicePreset {
        id: "discord",
        name: "Discord",
        url: "https://discord.com/app",
        color: "#5865F2",
        initials: "DC",
        custom: false,
    },
    ServicePreset {
        id: "telegram",
        name: "Telegram Web",
        url: "https://web.telegram.org",
        color: "#0088CC",
        initials: "TG",
        custom: false,
    },
    ServicePreset {
        id: "gmail",
        name: "Gmail",
        url: "https://mail.google.com",
        color: "#EA4335",
        initials: "GM",
        custom: false,
    },
    ServicePreset {
        id: "outlook",
        name: "Outlook Web",
        url: "https://outlook.live.com/mail",
        color: "#0A84FF",
        initials: "OL",
        custom: false,
    },
    ServicePreset {
        id: "notion",
        name: "Notion",
        url: "https://www.notion.so",
        color: "#3A3A3C",
        initials: "NT",
        custom: false,
    },
    ServicePreset {
        id: "github",
        name: "GitHub",
        url: "https://github.com",
        color: "#1D1D1F",
        initials: "GH",
        custom: false,
    },
    ServicePreset {
        id: "linear",
        name: "Linear",
        url: "https://linear.app",
        color: "#5E5CE6",
        initials: "LN",
        custom: false,
    },
    ServicePreset {
        id: "element",
        name: "Element",
        url: "https://app.element.io",
        color: "#0DBD8B",
        initials: "EL",
        custom: false,
    },
    ServicePreset {
        id: "mattermost",
        name: "Mattermost",
        url: "",
        color: "#166DE0",
        initials: "MM",
        custom: false,
    },
    ServicePreset {
        id: "zulip",
        name: "Zulip",
        url: "",
        color: "#6492FE",
        initials: "ZU",
        custom: false,
    },
    ServicePreset {
        id: "nextcloud",
        name: "Nextcloud",
        url: "",
        color: "#0082C9",
        initials: "NC",
        custom: false,
    },
    ServicePreset {
        id: "roundcube",
        name: "Roundcube",
        url: "",
        color: "#37BEFF",
        initials: "RC",
        custom: false,
    },
    ServicePreset {
        id: "rocketchat",
        name: "Rocket.Chat",
        url: "",
        color: "#F5455C",
        initials: "RO",
        custom: false,
    },
    ServicePreset {
        id: "custom",
        name: "Custom website",
        url: "",
        color: "#0A84FF",
        initials: "WB",
        custom: true,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::types::normalize_service_url;

    #[test]
    fn self_hosted_templates_leave_the_address_to_the_user() {
        for name in ["Mattermost", "Zulip", "Nextcloud", "Roundcube", "Rocket.Chat"] {
            let preset = SERVICE_CATALOG.iter().find(|p| p.name == name).unwrap();
            assert!(preset.is_self_hosted(), "{name}");
        }
        assert!(SERVICE_CATALOG.iter().any(|p| p.name == "Element"));
        for preset in SERVICE_CATALOG {
            assert_eq!(preset.url.is_empty(), normalize_service_url(preset.url).is_err());
        }
    }
}
