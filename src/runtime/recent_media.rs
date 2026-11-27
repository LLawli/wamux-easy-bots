//! The media of recent messages, by id: a reply that quotes a photo without
//! carrying a copy of it (some clients send only the quoted id) still finds
//! the photo the bot saw arrive.

use std::collections::{HashMap, VecDeque};

use crate::event::{Event, EventBody, Media};

/// How many media messages are remembered per runtime.
const REMEMBERED: usize = 2_000;

#[derive(Default)]
pub struct RecentMedia {
    order: VecDeque<(String, String)>,
    by_id: HashMap<(String, String), Box<Media>>,
}

impl RecentMedia {
    /// Remembers the event's media, and fills in the media of the message it
    /// quotes when the quote came without it.
    pub fn see(&mut self, event: &mut Event) {
        let EventBody::Message(m) = &mut event.body else {
            return;
        };
        if let Some(q) = &mut m.quoted
            && q.media.is_none()
        {
            q.media = self
                .by_id
                .get(&(event.account.clone(), q.id.clone()))
                .cloned();
        }
        if let Some(media) = &m.media {
            self.remember((event.account.clone(), m.key.id.clone()), media.clone());
        }
    }

    fn remember(&mut self, at: (String, String), media: Box<Media>) {
        if self.by_id.insert(at.clone(), media).is_some() {
            return;
        }
        self.order.push_back(at);
        if self.order.len() > REMEMBERED
            && let Some(oldest) = self.order.pop_front()
        {
            self.by_id.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{MediaKind, Message, MessageRef, Quoted};

    fn message(id: &str, media: Option<&str>, quoting: Option<&str>) -> Event {
        Event {
            account: "acc".into(),
            body: EventBody::Message(Message {
                key: MessageRef {
                    id: id.into(),
                    ..MessageRef::default()
                },
                media: media.map(|path| {
                    Box::new(Media {
                        kind: MediaKind::Image,
                        mime: "image/jpeg".into(),
                        direct_path: path.into(),
                        media_key: vec![],
                        file_enc_sha256: vec![],
                        file_sha256: vec![],
                        file_length: 1,
                        seconds: 0,
                        animated: false,
                    })
                }),
                quoted: quoting.map(|q| Quoted {
                    id: q.into(),
                    ..Quoted::default()
                }),
                ..Message::default()
            }),
        }
    }

    fn quoted_path(event: &Event) -> Option<String> {
        let EventBody::Message(m) = &event.body else {
            return None;
        };
        m.quoted
            .as_ref()?
            .media
            .as_ref()
            .map(|m| m.direct_path.clone())
    }

    #[test]
    fn a_bare_quote_finds_the_media_seen_before() {
        let mut recent = RecentMedia::default();
        recent.see(&mut message("FOTO", Some("/v/foto"), None));
        let mut reply = message("R1", None, Some("FOTO"));
        recent.see(&mut reply);
        assert_eq!(quoted_path(&reply).as_deref(), Some("/v/foto"));

        let mut unknown = message("R2", None, Some("OUTRA"));
        recent.see(&mut unknown);
        assert_eq!(quoted_path(&unknown), None);
    }

    #[test]
    fn only_the_latest_are_kept() {
        let mut recent = RecentMedia::default();
        for n in 0..=REMEMBERED {
            recent.see(&mut message(&format!("M{n}"), Some("/v/x"), None));
        }
        let mut oldest = message("R", None, Some("M0"));
        recent.see(&mut oldest);
        assert_eq!(quoted_path(&oldest), None);
        let mut newest = message("R", None, Some(&format!("M{REMEMBERED}")));
        recent.see(&mut newest);
        assert!(quoted_path(&newest).is_some());
    }
}
