//! The chats a workspace's webhooks post to.

use crate::config::AllowedHosts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatKind {
    Slack,
    Discord,
    Teams,
}

impl ChatKind {
    pub const ALL: [Self; 3] = [Self::Slack, Self::Discord, Self::Teams];

    /// Its name in the database, which a webhook's URL is sealed with.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::Discord => "discord",
            Self::Teams => "teams",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    /// Where the platform serves its incoming webhooks: a workspace needs no leave of the operator
    /// to post there.
    #[must_use]
    pub fn hosts(self) -> AllowedHosts {
        let hosts: &[&str] = match self {
            Self::Slack => &["hooks.slack.com"],
            Self::Discord => &["discord.com", "*.discord.com", "discordapp.com"],
            // A Workflows webhook, at its present and its former addresses, then a connector's.
            Self::Teams => &[
                "*.api.powerplatform.com",
                "*.logic.azure.com",
                "*.webhook.office.com",
            ],
        };
        AllowedHosts(hosts.iter().map(|&host| host.to_owned()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_the_name_of_every_kind() {
        for kind in ChatKind::ALL {
            let parsed = ChatKind::parse(kind.as_str());

            assert_eq!(parsed, Some(kind));
        }
    }
}
