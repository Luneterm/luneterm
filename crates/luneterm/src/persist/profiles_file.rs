//! `profiles.json` (plan "profiles", D6, D8, D21): the profiles to and from JSON.
//!
//! `{"version": 1, "new_tab": "<id>", "profiles": [{"id": "<id>", "name": "<text>", "color":
//! "<name>", "share": {"shell": bool, "powershell": bool, "git": bool, "cloud": bool}}, ...]}`;
//! `new_tab` is written only when set.
//!
//! **Boundary: an id read here becomes a path component.** Every id goes through
//! [`ProfileId::parse`] and nothing else; an entry whose id fails it is dropped.
//!
//! A file that is not JSON, is over the reader's limits, is not an object, or has a version other
//! than 1 is [`Reject`]ed whole (the store keeps a copy, the list is empty, and the file is not
//! saved over until the user changes a profile). Inside a good file each fault is repaired, never
//! a reason to refuse: an entry with a bad or missing id, or an id seen before, is dropped; a bad
//! or missing name becomes `Profile <id>`; a name already used gets ` 2`, ` 3`, ...; an unknown
//! colour is blue; a share flag that is missing or not a boolean is off; entries past
//! [`MAX_PROFILES`] are dropped; a `new_tab` that names no listed profile is unset.
//!
//! Members this build does not know are tolerated in the top-level object, in a profile and in
//! `share`, and written back after the known ones.

use std::collections::HashSet;

use lune_ui::json::{self, Value};

use super::json_write::{Json, WriteError};
use super::{Reject, read_version};
use crate::profiles::{
    MAX_NAME_CHARS, MAX_PROFILES, Profile, ProfileColor, ProfileId, Profiles, Share, basic_name,
};

/// The version this build writes and reads.
pub const PROFILES_VERSION: i64 = 1;

/// The profiles and what the file held that this build does not know.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProfilesDoc {
    pub profiles: Profiles,
    /// Top-level members this build has no field for, in file order.
    pub unknown: Vec<(String, Json)>,
}

const PROFILE_KEYS: [&str; 4] = ["id", "name", "color", "share"];
const SHARE_KEYS: [&str; 4] = ["shell", "powershell", "git", "cloud"];

fn member<'a>(members: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    members.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn string<'a>(members: &'a [(String, Value)], key: &str) -> Option<&'a str> {
    match member(members, key) {
        Some(Value::String(s)) => Some(s),
        _ => None,
    }
}

/// A flag that is missing, or not a boolean, is off.
fn flag(members: &[(String, Value)], key: &str) -> bool {
    matches!(member(members, key), Some(Value::Bool(true)))
}

fn carried(members: &[(String, Value)], known: &[&str]) -> Vec<(String, Json)> {
    members
        .iter()
        .filter(|(k, _)| !known.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), Json::from_value(v)))
        .collect()
}

/// `base`, or `base 2`, `base 3`, ... (cut to fit [`MAX_NAME_CHARS`]): the first that is not in
/// `used` (lower case).
fn unique_name(base: &str, used: &HashSet<String>) -> String {
    if !used.contains(&base.to_lowercase()) {
        return base.to_owned();
    }
    (2..)
        .map(|n| {
            let suffix = format!(" {n}");
            let room = MAX_NAME_CHARS - suffix.chars().count();
            let head: String = base.chars().take(room).collect();
            format!("{}{suffix}", head.trim_end())
        })
        .find(|candidate| !used.contains(&candidate.to_lowercase()))
        .unwrap_or_else(|| base.to_owned())
}

/// Reads a profiles file's bytes. See the module docs for what is rejected and what is repaired.
pub fn parse_profiles(bytes: &[u8]) -> Result<ProfilesDoc, Reject> {
    let value = json::parse(bytes).map_err(|_| Reject::Unreadable)?;
    let Value::Object(members) = &value else {
        return Err(Reject::NotAnObject);
    };
    // Only version 1 exists: an older number is as unknown as a newer one.
    read_version(members, PROFILES_VERSION)?;
    let mut list: Vec<Profile> = Vec::new();
    let mut used = HashSet::new();
    if let Some(Value::Array(items)) = member(members, "profiles") {
        for item in items {
            if list.len() >= MAX_PROFILES {
                break;
            }
            let Value::Object(entry) = item else {
                continue;
            };
            let Some(id) = string(entry, "id").and_then(ProfileId::parse) else {
                continue;
            };
            if list.iter().any(|p| p.id == id) {
                continue;
            }
            let name = string(entry, "name")
                .and_then(|n| basic_name(n).ok())
                .unwrap_or_else(|| format!("Profile {id}"));
            let name = unique_name(&name, &used);
            used.insert(name.to_lowercase());
            let color = string(entry, "color")
                .and_then(ProfileColor::from_name)
                .unwrap_or(ProfileColor::Blue);
            let (share, share_unknown) = match member(entry, "share") {
                Some(Value::Object(s)) => (
                    Share {
                        shell: flag(s, "shell"),
                        powershell: flag(s, "powershell"),
                        git: flag(s, "git"),
                        cloud: flag(s, "cloud"),
                    },
                    carried(s, &SHARE_KEYS),
                ),
                _ => (Share::default(), Vec::new()),
            };
            list.push(Profile {
                id,
                name,
                color,
                share,
                unknown: carried(entry, &PROFILE_KEYS),
                share_unknown,
            });
        }
    }
    let new_tab = string(members, "new_tab")
        .and_then(ProfileId::parse)
        .filter(|id| list.iter().any(|p| &p.id == id));
    Ok(ProfilesDoc {
        profiles: Profiles {
            list,
            new_tab,
            deleting: Vec::new(),
        },
        unknown: carried(members, &["version", "new_tab", "profiles"]),
    })
}

/// The text of a profiles file: `version`, `new_tab` when set, `profiles`, then the unknown
/// members.
pub fn render_profiles(doc: &ProfilesDoc) -> Result<String, WriteError> {
    let list = &doc.profiles.list[..doc.profiles.list.len().min(MAX_PROFILES)];
    let profiles: Vec<Json> = list
        .iter()
        .map(|p| {
            let mut share = vec![
                ("shell".to_owned(), Json::Bool(p.share.shell)),
                ("powershell".to_owned(), Json::Bool(p.share.powershell)),
                ("git".to_owned(), Json::Bool(p.share.git)),
                ("cloud".to_owned(), Json::Bool(p.share.cloud)),
            ];
            share.extend(p.share_unknown.iter().cloned());
            let mut members = vec![
                ("id".to_owned(), Json::Str(p.id.as_str().to_owned())),
                ("name".to_owned(), Json::Str(p.name.clone())),
                ("color".to_owned(), Json::Str(p.color.name().to_owned())),
                ("share".to_owned(), Json::Object(share)),
            ];
            members.extend(p.unknown.iter().cloned());
            Json::Object(members)
        })
        .collect();
    let mut members = vec![("version".to_owned(), Json::Int(PROFILES_VERSION))];
    // A `new_tab` that names no written profile is not written.
    if let Some(id) = doc
        .profiles
        .new_tab
        .as_ref()
        .filter(|id| list.iter().any(|p| &p.id == *id))
    {
        members.push(("new_tab".to_owned(), Json::Str(id.as_str().to_owned())));
    }
    members.push(("profiles".to_owned(), Json::Array(profiles)));
    members.extend(doc.unknown.iter().cloned());
    Json::Object(members).to_text()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> ProfileId {
        ProfileId::parse(text).expect("a valid id")
    }

    fn doc() -> ProfilesDoc {
        let mut profiles = Profiles::default();
        profiles
            .create(
                id("p7k2m"),
                "Client A",
                ProfileColor::Orange,
                Share {
                    shell: true,
                    powershell: false,
                    git: true,
                    cloud: true,
                },
            )
            .expect("first");
        profiles
            .create(
                id("q8n3p"),
                "Home \u{201c}lab\u{201d} \u{1f9ea}",
                ProfileColor::Purple,
                Share::default(),
            )
            .expect("second");
        profiles.set_new_tab(Some(&id("q8n3p")));
        ProfilesDoc {
            profiles,
            unknown: Vec::new(),
        }
    }

    fn parse(text: &str) -> ProfilesDoc {
        parse_profiles(text.as_bytes()).expect("a readable file")
    }

    #[test]
    fn the_file_is_written_in_the_documented_shape() {
        let text = render_profiles(&doc()).expect("writes");
        assert_eq!(
            text,
            concat!(
                r#"{"version":1,"new_tab":"q8n3p","profiles":["#,
                r#"{"id":"p7k2m","name":"Client A","color":"orange","share":"#,
                r#"{"shell":true,"powershell":false,"git":true,"cloud":true}},"#,
                r#"{"id":"q8n3p","name":"Home “lab” 🧪","color":"purple","share":"#,
                r#"{"shell":false,"powershell":false,"git":false,"cloud":false}}]}"#,
                "\n"
            )
        );
        // No `new_tab` member when none is set.
        let mut none = doc();
        none.profiles.new_tab = None;
        assert!(!render_profiles(&none).expect("writes").contains("new_tab"));
    }

    #[test]
    fn a_file_round_trips_with_unknown_members_at_every_level() {
        let mut d = doc();
        d.unknown = vec![("later".into(), Json::Array(vec![Json::Int(1), Json::Null]))];
        d.profiles.list[0].unknown = vec![("note".into(), Json::Str("kept".into()))];
        d.profiles.list[1].share_unknown = vec![("editor".into(), Json::Bool(true))];
        let text = render_profiles(&d).expect("writes");
        assert!(text.contains(r#""later":[1,null]"#), "{text}");
        assert!(text.contains(r#""note":"kept""#), "{text}");
        assert!(text.contains(r#""editor":true"#), "{text}");
        assert_eq!(parse_profiles(text.as_bytes()), Ok(d));
        // And again from a hand-written file with the unknown members first.
        let hand = parse(
            r#"{"zzz":{"a":1},"version":1,"profiles":[{"x":1,"id":"p7k2m","name":"A",
            "share":{"future":"yes","shell":true},"color":"teal","y":null}],"new_tab":"p7k2m"}"#,
        );
        assert_eq!(
            hand.unknown,
            [("zzz".into(), Json::Object(vec![("a".into(), Json::Int(1))]))]
        );
        let p = &hand.profiles.list[0];
        assert_eq!(p.unknown.len(), 2);
        assert_eq!(
            p.share_unknown,
            [("future".into(), Json::Str("yes".into()))]
        );
        let again = parse(&render_profiles(&hand).expect("writes"));
        assert_eq!(again, hand);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_rejected() {
        for (text, why) in [
            ("not json", Reject::Unreadable),
            ("", Reject::Unreadable),
            ("[]", Reject::NotAnObject),
            ("\"x\"", Reject::NotAnObject),
            (r#"{"profiles":[]}"#, Reject::MissingVersion),
            (r#"{"version":"1","profiles":[]}"#, Reject::MissingVersion),
            (r#"{"version":0,"profiles":[]}"#, Reject::OldVersion(0)),
            (r#"{"version":2,"profiles":[]}"#, Reject::NewerVersion(2)),
        ] {
            assert_eq!(parse_profiles(text.as_bytes()), Err(why), "{text}");
        }
        // Over the reader's depth limit.
        let deep = format!(
            r#"{{"version":1,"profiles":[],"x":{}{}}}"#,
            "[".repeat(40),
            "]".repeat(40)
        );
        assert_eq!(parse_profiles(deep.as_bytes()), Err(Reject::Unreadable));
    }

    #[test]
    fn an_entry_with_a_bad_missing_or_repeated_id_is_dropped() {
        let long = "a".repeat(17);
        let entries: Vec<String> = [
            r#"{"name":"no id"}"#.to_owned(),
            r#"{"id":5,"name":"number"}"#.to_owned(),
            r#"{"id":"default","name":"default"}"#.to_owned(),
            r#"{"id":"../..","name":"path"}"#.to_owned(),
            r#"{"id":"P7K2M","name":"upper"}"#.to_owned(),
            r#"{"id":"con","name":"device"}"#.to_owned(),
            format!(r#"{{"id":"{long}","name":"long"}}"#),
            r#"{"id":"p7k2а","name":"cyrillic"}"#.to_owned(),
            r#""just a string""#.to_owned(),
            "7".to_owned(),
            r#"{"id":"p7k2m","name":"first"}"#.to_owned(),
            r#"{"id":"p7k2m","name":"again"}"#.to_owned(),
            r#"{"id":"q8n3p","name":"second"}"#.to_owned(),
        ]
        .to_vec();
        let d = parse(&format!(
            r#"{{"version":1,"profiles":[{}]}}"#,
            entries.join(",")
        ));
        let names: Vec<_> = d.profiles.list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["first", "second"]);
        // `profiles` of the wrong type is an empty list.
        for other in ["null", "{}", "\"x\"", "3"] {
            let d = parse(&format!(r#"{{"version":1,"profiles":{other}}}"#));
            assert!(d.profiles.list.is_empty(), "{other}");
        }
    }

    #[test]
    fn a_bad_name_becomes_profile_id_and_a_used_one_gets_a_number() {
        let cases = [
            // bad: missing, wrong type, empty, blank, too long, control, "Default"
            (r#"{"id":"aaaaa"}"#, "Profile aaaaa"),
            (r#"{"id":"bbbbb","name":7}"#, "Profile bbbbb"),
            (r#"{"id":"ccccc","name":""}"#, "Profile ccccc"),
            (r#"{"id":"ddddd","name":"  "}"#, "Profile ddddd"),
            (
                r#"{"id":"eeeee","name":"123456789012345678901234567890123"}"#,
                "Profile eeeee",
            ),
            (r#"{"id":"fffff","name":"a\nb"}"#, "Profile fffff"),
            (r#"{"id":"ggggg","name":"DEFAULT"}"#, "Profile ggggg"),
            // used: whatever the case, and after trimming
            (r#"{"id":"hhhhh","name":"Work"}"#, "Work"),
            (r#"{"id":"jjjjj","name":" work "}"#, "work 2"),
            (r#"{"id":"kkkkk","name":"WORK"}"#, "WORK 3"),
            (
                r#"{"id":"mmmmm","name":"Profile aaaaa"}"#,
                "Profile aaaaa 2",
            ),
        ];
        let entries: Vec<&str> = cases.iter().map(|(e, _)| *e).collect();
        let d = parse(&format!(
            r#"{{"version":1,"profiles":[{}]}}"#,
            entries.join(",")
        ));
        let got: Vec<_> = d.profiles.list.iter().map(|p| p.name.as_str()).collect();
        let want: Vec<_> = cases.iter().map(|(_, n)| *n).collect();
        assert_eq!(got, want);
        // Every repaired name passes the rules for a new one.
        for p in &d.profiles.list {
            let others = Profiles {
                list: d
                    .profiles
                    .list
                    .iter()
                    .filter(|o| o.id != p.id)
                    .cloned()
                    .collect(),
                new_tab: None,
                deleting: Vec::new(),
            };
            assert_eq!(
                others.valid_name(&p.name, None).as_deref(),
                Ok(p.name.as_str())
            );
        }
    }

    #[test]
    fn a_repeated_name_of_full_length_is_cut_to_fit_its_number() {
        let name = "n".repeat(32);
        let d = parse(&format!(
            r#"{{"version":1,"profiles":[{{"id":"aaaaa","name":"{name}"}},{{"id":"bbbbb","name":"{name}"}}]}}"#
        ));
        let second = &d.profiles.list[1].name;
        assert_eq!(second.chars().count(), 32);
        assert!(
            second.ends_with(" 2") && second.starts_with("nnn"),
            "{second}"
        );
        // A name that ends in a space where the cut falls does not get two spaces.
        let spaced = format!("{} b", "n".repeat(29));
        let d = parse(&format!(
            r#"{{"version":1,"profiles":[{{"id":"aaaaa","name":"{spaced}"}},{{"id":"bbbbb","name":"{spaced}"}}]}}"#
        ));
        let second = &d.profiles.list[1].name;
        assert!(!second.contains("  "), "{second:?}");
        assert!(second.chars().count() <= 32);
    }

    #[test]
    fn an_unknown_colour_is_blue_and_a_known_one_is_kept() {
        let d = parse(
            r#"{"version":1,"profiles":[
            {"id":"aaaaa","color":"teal"},{"id":"bbbbb","color":"Teal"},{"id":"ccccc","color":7},
            {"id":"ddddd"},{"id":"eeeee","color":"red"}]}"#,
        );
        let colours: Vec<_> = d.profiles.list.iter().map(|p| p.color).collect();
        use ProfileColor::{Blue, Teal};
        assert_eq!(colours, [Teal, Blue, Blue, Blue, Blue]);
    }

    #[test]
    fn a_share_flag_that_is_missing_or_not_a_boolean_is_off() {
        let d = parse(
            r#"{"version":1,"profiles":[
            {"id":"aaaaa","share":{"shell":true,"powershell":true,"git":true,"cloud":true}},
            {"id":"bbbbb","share":{"shell":"true","powershell":1,"git":null,"cloud":[true]}},
            {"id":"ccccc","share":{"git":true}},
            {"id":"ddddd","share":"all"},
            {"id":"eeeee","share":[true,true]},
            {"id":"fffff"}]}"#,
        );
        let flags: Vec<_> = d
            .profiles
            .list
            .iter()
            .map(|p| {
                (
                    p.share.shell,
                    p.share.powershell,
                    p.share.git,
                    p.share.cloud,
                )
            })
            .collect();
        assert_eq!(
            flags,
            [
                (true, true, true, true),
                (false, false, false, false),
                (false, false, true, false),
                (false, false, false, false),
                (false, false, false, false),
                (false, false, false, false),
            ]
        );
    }

    #[test]
    fn entries_past_32_are_dropped_and_a_bad_one_does_not_use_a_place() {
        let mut entries = vec![r#"{"name":"bad"}"#.to_owned()];
        entries.extend((0..40).map(|n| format!(r#"{{"id":"p{n:04}","name":"P{n}"}}"#)));
        let d = parse(&format!(
            r#"{{"version":1,"profiles":[{}]}}"#,
            entries.join(",")
        ));
        assert_eq!(d.profiles.list.len(), MAX_PROFILES);
        assert_eq!(d.profiles.list[31].id.as_str(), "p0031");
        // Writing keeps to the limit too.
        let mut many = d.clone();
        many.profiles
            .list
            .extend(d.profiles.list.iter().cloned().map(|mut p| {
                p.id = id(&format!("z{}", &p.id.as_str()[1..]));
                p
            }));
        let again = parse(&render_profiles(&many).expect("writes"));
        assert_eq!(again.profiles.list.len(), MAX_PROFILES);
    }

    #[test]
    fn a_new_tab_that_names_no_profile_is_unset() {
        let with = |new_tab: &str| {
            parse(&format!(
                r#"{{"version":1,"new_tab":{new_tab},"profiles":[{{"id":"aaaaa","name":"A"}}]}}"#
            ))
            .profiles
            .new_tab
        };
        assert_eq!(with(r#""aaaaa""#), Some(id("aaaaa")));
        for bad in [
            r#""bbbbb""#,
            r#""default""#,
            r#""""#,
            "7",
            "null",
            r#""../x""#,
            r#""AAAAA""#,
        ] {
            assert_eq!(with(bad), None, "{bad}");
        }
        // The profile it named was dropped as invalid: unset.
        let d = parse(r#"{"version":1,"new_tab":"aaaaa","profiles":[{"id":"con"}]}"#);
        assert_eq!(d.profiles.new_tab, None);
    }

    #[test]
    fn a_file_over_the_readers_limit_is_rejected() {
        let mut text = String::from(r#"{"version":1,"profiles":[],"pad":""#);
        text.push_str(&"x".repeat(lune_ui::json::MAX_INPUT));
        text.push_str("\"}");
        assert_eq!(parse_profiles(text.as_bytes()), Err(Reject::Unreadable));
    }
}
