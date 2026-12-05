//! Contract v0.33: what a spotted word MEANS, as one small closed vocabulary.
//!
//! A gateway that received the `intents` map tags each `keyword` fact with the
//! class it derived from that map, so it can stop guessing — the R1 gateway
//! 2.5.1 treated every non-retreat hit as a wake, set itself `listening` and
//! paused external playback on 「暂停播放」 too. The class is a DECLARATION, not
//! a decision: the core still resolves the intent from its own table (it alone
//! knows what the household configured), and when an older gateway sends no
//! class the core infers it from that same table — the map it deploys.

use crate::interaction::KeywordIntent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeywordClass {
    /// The wake phrase.
    Wake,
    /// A direct command word (pause / continue / next / stop).
    Shortcut,
    /// A session-end word. The wire value `exit` — a gateway's name for a
    /// word in its local-exit set — normalizes to this: it is the same set.
    Retreat,
}

impl KeywordClass {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Shortcut => "shortcut",
            Self::Retreat => "retreat",
        }
    }

    /// Parse `Keyword.class`. `None` for absent, empty or unknown text: an
    /// unknown value is evidence to log, never a reason to drop a hit.
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "wake" => Some(Self::Wake),
            "shortcut" => Some(Self::Shortcut),
            "retreat" | "exit" => Some(Self::Retreat),
            _ => None,
        }
    }

    /// The class of an intent the core resolved itself.
    pub(crate) const fn of(intent: KeywordIntent) -> Self {
        match intent {
            KeywordIntent::Wake => Self::Wake,
            KeywordIntent::Retreat => Self::Retreat,
            KeywordIntent::Pause | KeywordIntent::Continue => Self::Shortcut,
            KeywordIntent::Next | KeywordIntent::Stop => Self::Shortcut,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_wire_class_parses_and_unknown_text_is_not_an_error() {
        assert_eq!(KeywordClass::parse("wake"), Some(KeywordClass::Wake));
        assert_eq!(
            KeywordClass::parse("shortcut"),
            Some(KeywordClass::Shortcut)
        );
        // `exit` is the gateway-side name for the local-exit (retreat) set.
        assert_eq!(KeywordClass::parse("retreat"), Some(KeywordClass::Retreat));
        assert_eq!(KeywordClass::parse(" exit "), Some(KeywordClass::Retreat));
        assert_eq!(KeywordClass::parse(""), None);
        assert_eq!(KeywordClass::parse("WAKE"), None);
        assert_eq!(KeywordClass::parse("something-new"), None);
    }

    #[test]
    fn every_intent_has_exactly_one_class() {
        for (intent, class) in [
            (KeywordIntent::Wake, KeywordClass::Wake),
            (KeywordIntent::Retreat, KeywordClass::Retreat),
            (KeywordIntent::Pause, KeywordClass::Shortcut),
            (KeywordIntent::Continue, KeywordClass::Shortcut),
            (KeywordIntent::Next, KeywordClass::Shortcut),
            (KeywordIntent::Stop, KeywordClass::Shortcut),
        ] {
            assert_eq!(KeywordClass::of(intent), class);
            assert_eq!(KeywordClass::parse(class.as_str()), Some(class));
        }
    }
}
