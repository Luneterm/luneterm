use std::cell::Cell;
use std::collections::HashSet;

use super::*;

fn id(text: &str) -> ProfileId {
    ProfileId::parse(text).expect("a valid id")
}

#[test]
fn an_id_is_exactly_five_to_sixteen_lower_case_ascii_letters_and_digits() {
    for ok in [
        "p7k2m",
        "abcde",
        "12345",
        "a2345678901234ab",
        "defaul",
        "default1",
    ] {
        assert_eq!(ProfileId::parse(ok).expect(ok).as_str(), ok);
    }
    let seventeen = "a".repeat(17);
    for bad in [
        "",
        "con",
        "nul",
        "com1",
        "abcd",
        "ABCDE",
        "p7k2M",
        "p7k2m/",
        "../..",
        "..",
        "p7k2.",
        "p7k2m\n",
        " p7k2m",
        "p7k2m ",
        "p7k2-m",
        "p7k2_m",
        "default",
        seventeen.as_str(),
        // U+0430 CYRILLIC SMALL LETTER A: looks like `a`, is not.
        "p7k2\u{430}",
        "\u{430}bcde",
        // Fullwidth digits.
        "p7k2\u{ff12}",
        "p7k2m\0",
    ] {
        assert_eq!(ProfileId::parse(bad), None, "{bad:?}");
    }
}

/// Bytes from a list, then zeros.
fn bytes(list: &[u8]) -> impl FnMut(&mut [u8]) -> io::Result<()> + '_ {
    let at = Cell::new(0);
    move |out: &mut [u8]| {
        for b in out {
            *b = list.get(at.get()).copied().unwrap_or(0);
            at.set(at.get() + 1);
        }
        Ok(())
    }
}

#[test]
fn a_generated_id_has_five_characters_and_starts_with_a_letter() {
    // Byte 0..=21 pick a letter for the first character; the others pick from all 30.
    let mut random = bytes(&[0, 22, 23, 29, 21, 5]);
    let made = ProfileId::generate(&mut random, &|_| false).expect("an id");
    // 0 -> a; 22 -> the 23rd of the alphabet, `2`; 23 -> `3`; 29 -> `9`; 21 -> `z`.
    assert_eq!(made.as_str(), "a239z");
    assert_eq!(ProfileId::parse(made.as_str()), Some(made));
}

#[test]
fn a_byte_past_the_unbiased_range_is_drawn_again() {
    // For the first character the bound is 242 (11 x 22): 242 and 255 are refused. For the
    // others it is 240 (8 x 30): 240 is refused.
    let mut random = bytes(&[255, 242, 1, 240, 0, 0, 0, 0]);
    let made = ProfileId::generate(&mut random, &|_| false).expect("an id");
    assert_eq!(made.as_str(), "baaaa");
}

#[test]
fn every_character_of_the_alphabet_is_reachable_and_nothing_else() {
    let mut seen = HashSet::new();
    let mut first_seen = HashSet::new();
    for start in 0..=255u8 {
        let list: Vec<u8> = (0..5).map(|i| start.wrapping_add(i * 7)).collect();
        let made = ProfileId::generate(&mut bytes(&list), &|_| false).expect("an id");
        let text = made.as_str();
        assert_eq!(text.len(), 5, "{text}");
        first_seen.insert(text.as_bytes()[0]);
        seen.extend(text.bytes());
        assert!(text.as_bytes()[0].is_ascii_lowercase(), "{text}");
    }
    let alphabet: HashSet<u8> = ALPHABET.iter().copied().collect();
    assert!(seen.is_subset(&alphabet));
    assert_eq!(first_seen.len(), LETTERS);
    for banned in b"ilou01" {
        assert!(!alphabet.contains(banned));
    }
}

#[test]
fn a_taken_id_is_not_made_and_the_tries_are_bounded() {
    let tries = Cell::new(0);
    // The first id made is taken, the second is free.
    let taken = |_: &ProfileId| {
        tries.set(tries.get() + 1);
        tries.get() == 1
    };
    let mut random = bytes(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]);
    let made = ProfileId::generate(&mut random, &taken).expect("an id");
    assert_eq!((tries.get(), made.as_str()), (2, "bbbbb"));

    let tries = Cell::new(0);
    let always = |_: &ProfileId| {
        tries.set(tries.get() + 1);
        true
    };
    assert!(ProfileId::generate(&mut bytes(&[]), &always).is_err());
    assert_eq!(tries.get(), 64);
}

#[test]
fn a_failing_or_stuck_random_source_is_an_error() {
    let mut failing = |_: &mut [u8]| Err(io::Error::from(io::ErrorKind::PermissionDenied));
    assert!(ProfileId::generate(&mut failing, &|_| false).is_err());
    // A source that only gives bytes the bias rule refuses never ends in an id.
    let mut stuck = |out: &mut [u8]| {
        out.fill(255);
        Ok(())
    };
    assert!(ProfileId::generate(&mut stuck, &|_| false).is_err());
}

#[test]
fn the_real_random_source_gives_valid_distinct_ids() {
    let mut seen = HashSet::new();
    let mut random = |out: &mut [u8]| crate::ctl::token::random(out);
    for _ in 0..200 {
        let made = ProfileId::generate(&mut random, &|_| false).expect("an id");
        assert!(ProfileId::parse(made.as_str()).is_some(), "{made}");
        seen.insert(made);
    }
    // 22 x 30^4 ids: 200 draws that all collide would mean a broken source.
    assert!(seen.len() > 190, "{}", seen.len());
}

#[test]
fn the_paths_are_built_from_a_validated_id_only() {
    let config = Path::new("/c");
    let p = id("p7k2m");
    assert_eq!(profile_dir(config, &p), Path::new("/c/profiles/p7k2m"));
    assert_eq!(home_dir(config, &p), Path::new("/c/profiles/p7k2m/home"));
}

#[test]
fn the_seven_colours_have_their_names_and_values() {
    let want = [
        ("blue", [0x7a, 0xa2, 0xf7]),
        ("teal", [0x4f, 0xb8, 0xb0]),
        ("green", [0x8f, 0xc4, 0x6b]),
        ("yellow", [0xe2, 0xb9, 0x3d]),
        ("orange", [0xe0, 0x97, 0x5a]),
        ("pink", [0xe5, 0x7b, 0x8b]),
        ("purple", [0xb4, 0x8a, 0xe8]),
    ];
    assert_eq!(ProfileColor::ALL.len(), want.len());
    for (color, (name, rgb)) in ProfileColor::ALL.into_iter().zip(want) {
        assert_eq!((color.name(), color.rgb()), (name, rgb));
        assert_eq!(ProfileColor::from_name(name), Some(color));
    }
    for bad in ["", "Blue", "red", "grey", "blue "] {
        assert_eq!(ProfileColor::from_name(bad), None, "{bad:?}");
    }
}

#[test]
fn the_recommended_share_is_the_shell_and_powershell_files() {
    assert_eq!(
        Share::recommended(),
        Share {
            shell: true,
            powershell: true,
            git: false,
            cloud: false,
        }
    );
    assert_eq!(
        Share::default(),
        Share {
            shell: false,
            powershell: false,
            git: false,
            cloud: false,
        }
    );
}

fn two() -> Profiles {
    let mut p = Profiles::default();
    p.create(
        id("aaaaa"),
        "Work",
        ProfileColor::Blue,
        Share::recommended(),
    )
    .expect("first");
    p.create(
        id("bbbbb"),
        "Home lab",
        ProfileColor::Teal,
        Share::default(),
    )
    .expect("second");
    p
}

#[test]
fn a_name_is_one_to_32_characters_after_trimming() {
    let p = two();
    assert_eq!(
        p.valid_name("  Client A  ", None).as_deref(),
        Ok("Client A")
    );
    assert_eq!(p.valid_name("", None), Err(NameError::Empty));
    assert_eq!(p.valid_name(" \t ", None), Err(NameError::Empty));
    assert_eq!(p.valid_name(&"x".repeat(32), None), Ok("x".repeat(32)));
    assert_eq!(p.valid_name(&"x".repeat(33), None), Err(NameError::TooLong));
    // Characters, not bytes.
    assert_eq!(p.valid_name(&"é".repeat(32), None), Ok("é".repeat(32)));
    assert_eq!(p.valid_name(&"é".repeat(33), None), Err(NameError::TooLong));
    for bad in ["a\nb", "a\tb", "a\u{7f}b", "\u{1b}[31m", "a\0b", "a\u{85}b"] {
        assert_eq!(p.valid_name(bad, None), Err(NameError::Control), "{bad:?}");
    }
}

/// A name shows in the tab marks, the band and the OS title, so it refuses what the group editor
/// refuses: the bidi controls that reorder text around it and the line and paragraph separators.
#[test]
fn a_name_refuses_the_characters_the_group_editor_refuses() {
    let p = two();
    let bidi = [0x061c, 0x200e, 0x200f]
        .into_iter()
        .chain(0x202a..=0x202e)
        .chain(0x2066..=0x2069);
    for c in bidi.chain([0x2028, 0x2029]).filter_map(char::from_u32) {
        let bad = format!("Wo{c}rk 2");
        assert_eq!(p.valid_name(&bad, None), Err(NameError::Control), "{bad:?}");
        assert!(!crate::ctl::label_ok(&bad, MAX_NAME_CHARS), "{bad:?}");
    }
    // Not bidi controls: the zero-width joiner of emoji sequences stays.
    assert!(p.valid_name("Dev \u{1F468}\u{200D}\u{1F4BB}", None).is_ok());
}

#[test]
fn a_name_is_unique_whatever_the_case_and_never_default() {
    let p = two();
    for taken in ["Work", "work", "WORK", " wOrK ", "home LAB"] {
        assert_eq!(p.valid_name(taken, None), Err(NameError::Taken), "{taken}");
    }
    for reserved in ["Default", "default", "DEFAULT", " Default "] {
        assert_eq!(p.valid_name(reserved, None), Err(NameError::Reserved));
    }
    assert!(p.valid_name("Default 2", None).is_ok());
    // The profile being renamed may keep its own name, in another case.
    assert_eq!(
        p.valid_name("WORK", Some(&id("aaaaa"))).as_deref(),
        Ok("WORK")
    );
    assert_eq!(
        p.valid_name("work", Some(&id("bbbbb"))),
        Err(NameError::Taken)
    );
}

#[test]
fn create_adds_at_the_end_and_refuses_what_the_rules_refuse() {
    let mut p = two();
    assert_eq!(
        p.create(id("aaaaa"), "Other", ProfileColor::Pink, Share::default()),
        Err(CreateError::DuplicateId)
    );
    assert_eq!(
        p.create(id("ccccc"), "work", ProfileColor::Pink, Share::default()),
        Err(CreateError::Name(NameError::Taken))
    );
    assert_eq!(p.list.len(), 2);
    p.create(id("ccccc"), " Third ", ProfileColor::Pink, Share::default())
        .expect("third");
    let last = p.list.last().expect("last");
    assert_eq!((last.id.as_str(), last.name.as_str()), ("ccccc", "Third"));
}

#[test]
fn there_are_at_most_32_profiles() {
    let mut p = Profiles::default();
    for n in 0..MAX_PROFILES {
        p.create(
            id(&format!("p{n:04}")),
            &format!("Profile {n}"),
            ProfileColor::Blue,
            Share::default(),
        )
        .expect("room");
    }
    assert_eq!(
        p.create(
            id("zzzzz"),
            "One more",
            ProfileColor::Blue,
            Share::default()
        ),
        Err(CreateError::TooMany)
    );
    assert_eq!(p.list.len(), MAX_PROFILES);
}

#[test]
fn rename_recolour_and_share_change_one_profile() {
    let mut p = two();
    assert_eq!(p.rename(&id("aaaaa"), " Client "), Ok(true));
    assert_eq!(p.rename(&id("aaaaa"), "home lab"), Err(NameError::Taken));
    assert_eq!(p.rename(&id("zzzzz"), "Fine"), Ok(false));
    assert!(p.recolour(&id("bbbbb"), ProfileColor::Purple));
    assert!(!p.recolour(&id("zzzzz"), ProfileColor::Purple));
    let all = Share {
        shell: true,
        powershell: true,
        git: true,
        cloud: true,
    };
    assert!(p.set_share(&id("bbbbb"), all));
    assert!(!p.set_share(&id("zzzzz"), all));
    let (a, b) = (&p.list[0], &p.list[1]);
    assert_eq!((a.name.as_str(), a.color), ("Client", ProfileColor::Blue));
    assert_eq!(
        (b.name.as_str(), b.color, b.share),
        ("Home lab", ProfileColor::Purple, all)
    );
}

#[test]
fn removing_the_new_tab_profile_clears_it() {
    let mut p = two();
    assert!(p.set_new_tab(Some(&id("bbbbb"))));
    assert!(!p.set_new_tab(Some(&id("zzzzz"))), "not listed");
    assert_eq!(p.new_tab, Some(id("bbbbb")));
    // Removing another profile leaves it.
    assert_eq!(p.remove(&id("aaaaa")).map(|x| x.name), Some("Work".into()));
    assert_eq!(p.new_tab, Some(id("bbbbb")));
    assert!(p.remove(&id("aaaaa")).is_none());
    assert!(p.remove(&id("bbbbb")).is_some());
    assert_eq!(p.new_tab, None);
    assert!(p.list.is_empty());
    assert!(p.set_new_tab(None));
}

#[test]
fn default_is_position_one_and_the_list_follows() {
    let p = two();
    assert_eq!(p.position(&id("aaaaa")), Some(2));
    assert_eq!(p.position(&id("bbbbb")), Some(3));
    assert_eq!(p.position(&id("zzzzz")), None);
    assert_eq!(p.at_position(0), None);
    assert_eq!(p.at_position(1), Some(Choice::Default));
    assert_eq!(p.at_position(2), Some(Choice::Profile(id("aaaaa"))));
    assert_eq!(p.at_position(3), Some(Choice::Profile(id("bbbbb"))));
    assert_eq!(p.at_position(4), None);
    assert_eq!(Profiles::default().at_position(1), Some(Choice::Default));
    assert_eq!(Profiles::default().at_position(2), None);
}
