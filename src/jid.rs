//! WhatsApp addresses (jids) as text: `user[:device]@server`.

/// The jid without its device suffix: `5561999990000:16@s.whatsapp.net`
/// becomes `5561999990000@s.whatsapp.net`. A device names one of a person's
/// phones; the bots always mean the person.
pub fn bare(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, server)) => {
            let user = user.split_once(':').map_or(user, |(u, _)| u);
            format!("{user}@{server}")
        }
        None => jid.to_owned(),
    }
}

/// The part before `@` (and before any device suffix).
pub fn user(jid: &str) -> &str {
    let user = jid.split_once('@').map_or(jid, |(u, _)| u);
    user.split_once(':').map_or(user, |(u, _)| u)
}

/// A person as a jid: a jid without its device, or a phone number written
/// any way (`+55 61 99999-0000`) as a phone jid.
pub fn person(written: &str) -> String {
    let written = written.trim();
    if written.contains('@') {
        return bare(written);
    }
    let digits: String = written.chars().filter(char::is_ascii_digit).collect();
    format!("{digits}@s.whatsapp.net")
}

pub fn is_phone(jid: &str) -> bool {
    jid.ends_with("@s.whatsapp.net")
}

pub fn is_lid(jid: &str) -> bool {
    jid.ends_with("@lid")
}

/// Whether a person named in a bot file (`5561999990000`, `+55 61 99999-0000`,
/// a phone jid or a `@lid`) is the one behind `jid`.
pub fn names(written: &str, jid: &str) -> bool {
    if written.contains('@') {
        return bare(written) == bare(jid);
    }
    let digits: String = written.chars().filter(char::is_ascii_digit).collect();
    !digits.is_empty() && is_phone(jid) && user(jid) == digits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_is_a_jid_or_a_number() {
        assert_eq!(person("123:4@lid"), "123@lid");
        assert_eq!(
            person(" +55 61 99999-0000 "),
            "5561999990000@s.whatsapp.net"
        );
    }

    #[test]
    fn bare_drops_the_device() {
        assert_eq!(
            bare("5561999990000:16@s.whatsapp.net"),
            "5561999990000@s.whatsapp.net"
        );
        assert_eq!(bare("123:2@lid"), "123@lid");
        assert_eq!(bare("120363000000000001@g.us"), "120363000000000001@g.us");
        assert_eq!(bare("not-a-jid"), "not-a-jid");
    }

    #[test]
    fn user_part() {
        assert_eq!(user("5561999990000:16@s.whatsapp.net"), "5561999990000");
        assert_eq!(user("123@lid"), "123");
    }

    #[test]
    fn a_person_written_as_a_phone_number() {
        let jid = "5561999990000@s.whatsapp.net";
        assert!(names("5561999990000", jid));
        assert!(names("+55 61 99999-0000", jid));
        assert!(names(
            "5561999990000@s.whatsapp.net",
            "5561999990000:3@s.whatsapp.net"
        ));
        assert!(!names("5561999990000", "5561999990000@lid"));
        assert!(!names("556199999", jid));
        assert!(!names("", jid));
    }

    #[test]
    fn a_person_written_as_a_lid() {
        assert!(names("123@lid", "123@lid"));
        assert!(!names("123@lid", "1234@lid"));
    }
}
