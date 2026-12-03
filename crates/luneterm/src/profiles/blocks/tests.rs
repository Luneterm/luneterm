use std::fs;
use std::path::PathBuf;
use std::process::Command;

use super::*;

const B: &str = "# >>> luneterm profile: shared from your home >>>";
const E: &str = "# <<< luneterm profile: shared from your home <<<";
const NOTE: &str = "# Managed by Luneterm (Settings > Profiles). This block is rewritten; put your own lines below it.";

/// The block of `text`, as the editor writes it.
fn blk(text: &str) -> String {
    format!("{B}\n{NOTE}\n{text}{E}\n")
}

fn write_of(edit: Edit) -> Vec<u8> {
    match edit {
        Edit::Write(bytes) => bytes,
        other => panic!("expected a write, got {other:?}"),
    }
}

fn ed_as(bom: Bom, existing: Option<&[u8]>, want: Option<&str>) -> Edit {
    edit(existing, want, "#", bom)
}

/// Both BOM modes, which must agree on a file that does not start with a UTF-8 BOM.
fn ed(existing: Option<&[u8]>, want: Option<&str>) -> Edit {
    let mark = ed_as(Bom::Mark, existing, want);
    if !existing.is_some_and(|b| b.starts_with(BOM)) {
        assert_eq!(
            ed_as(Bom::Text, existing, want),
            mark,
            "the two modes differ on {existing:?}"
        );
    }
    mark
}

// ---------------------------------------------------------------------------------- the editor

#[test]
fn the_markers_and_the_block_are_the_documented_lines() {
    assert_eq!(begin("#"), B);
    assert_eq!(end("#"), E);
    assert_eq!(block("#", "x\ny\n"), blk("x\ny\n"));
    // A text with no final line end gets one.
    assert_eq!(block("#", "x"), blk("x\n"));
}

#[test]
fn no_file_gives_the_block_or_nothing() {
    assert_eq!(ed(None, Some("a\n")), Edit::Write(blk("a\n").into_bytes()));
    assert_eq!(ed(None, None), Edit::Keep);
}

#[test]
fn a_file_with_no_marker_gets_the_block_first_and_its_bytes_unchanged() {
    for file in [
        &b"alias a=b\n"[..],
        b"no final newline",
        b"crlf\r\nlines\r\n",
        b"",
        b"\xfe binary \xff\xfe \x00 \n",
        // The marker words inside a longer line, or indented, are not a marker line.
        b"echo '# >>> luneterm profile: shared from your home >>>'\n",
        b"  # >>> luneterm profile: shared from your home >>>\n",
        b"# >>> luneterm profile: shared from your home >>>x\n",
    ] {
        let want = write_of(ed(Some(file), Some("a\n")));
        assert_eq!(want, [blk("a\n").as_bytes(), file].concat(), "{file:?}");
        assert_eq!(ed(Some(file), None), Edit::Keep, "{file:?}");
    }
}

#[test]
fn a_block_is_replaced_in_place_and_kept_when_equal() {
    let before = "export A=1\n";
    let after = "# mine\n";
    let file = format!("{before}{}{after}", blk("old\n"));
    assert_eq!(
        write_of(ed(Some(file.as_bytes()), Some("new\n"))),
        format!("{before}{}{after}", blk("new\n")).into_bytes()
    );
    assert_eq!(ed(Some(file.as_bytes()), Some("old\n")), Edit::Keep);
    // Only a block.
    let only = blk("old\n");
    assert_eq!(
        write_of(ed(Some(only.as_bytes()), Some("new\n"))),
        blk("new\n").into_bytes()
    );
    // At the start, the middle and the end.
    for file in [
        format!("{}rest\n", blk("old\n")),
        format!("top\n{}rest\n", blk("old\n")),
        format!("top\n{}", blk("old\n")),
    ] {
        assert_eq!(
            write_of(ed(Some(file.as_bytes()), Some("new\n"))),
            file.replace("old\n", "new\n").into_bytes()
        );
    }
}

#[test]
fn a_block_is_removed_with_its_lines_and_the_one_line_break_after_end() {
    let file = format!("a\n{}b\n", blk("t\n"));
    assert_eq!(write_of(ed(Some(file.as_bytes()), None)), b"a\nb\n");
    // The user's blank lines around it stay.
    let file = format!("a\n\n{}\nb\n", blk("t\n"));
    assert_eq!(write_of(ed(Some(file.as_bytes()), None)), b"a\n\n\nb\n");
    // A block at the start or at the end.
    let file = format!("{}b", blk("t\n"));
    assert_eq!(write_of(ed(Some(file.as_bytes()), None)), b"b");
    let file = format!("a\n{}", blk("t\n"));
    assert_eq!(write_of(ed(Some(file.as_bytes()), None)), b"a\n");
    // Nothing but the block, or the block and white space: the file goes.
    assert_eq!(ed(Some(blk("t\n").as_bytes()), None), Edit::Delete);
    let file = format!("\n  \n{}\t\r\n", blk("t\n"));
    assert_eq!(ed(Some(file.as_bytes()), None), Edit::Delete);
    // Not white space: kept.
    let file = format!("{}x", blk("t\n"));
    assert_eq!(write_of(ed(Some(file.as_bytes()), None)), b"x");
}

#[test]
fn crlf_files_are_matched_and_only_the_block_is_touched() {
    let file = format!("a\r\n{B}\r\n{NOTE}\r\nold\r\n{E}\r\nb\r\n");
    // Equal text is not equal bytes (the block was written with \n): it is rewritten, the
    // user's lines and the line end after END keep their \r\n.
    assert_eq!(
        write_of(ed(Some(file.as_bytes()), Some("new\n"))),
        format!("a\r\n{B}\n{NOTE}\nnew\n{E}\r\nb\r\n").into_bytes()
    );
    // Removal takes the \r\n after END with it.
    assert_eq!(write_of(ed(Some(file.as_bytes()), None)), b"a\r\nb\r\n");
    // Trailing spaces and tabs on a marker line do not hide it.
    let spaced = format!("{B} \t\n{NOTE}\nold\n{E}  \nb\n");
    assert_eq!(write_of(ed(Some(spaced.as_bytes()), None)), b"b\n");
    // The rewritten block is then equal.
    let again = write_of(ed(Some(file.as_bytes()), Some("new\n")));
    assert_eq!(ed(Some(&again), Some("new\n")), Edit::Keep);
}

#[test]
fn an_end_line_with_no_line_end_is_replaced_without_adding_one() {
    let file = format!("a\n{B}\n{NOTE}\nold\n{E}");
    assert_eq!(
        write_of(ed(Some(file.as_bytes()), Some("new\n"))),
        format!("a\n{B}\n{NOTE}\nnew\n{E}").into_bytes()
    );
    assert_eq!(write_of(ed(Some(file.as_bytes()), None)), b"a\n");
    assert_eq!(ed(Some(file.as_bytes()), Some("old\n")), Edit::Keep);
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

#[test]
fn each_file_says_how_its_reader_takes_a_bom() {
    // F12: the shells of sh, bash, zsh and dash read a BOM as text; PowerShell, git and fish
    // skip it.
    for (file, bom) in [
        (File::Zshenv, Bom::Text),
        (File::Zprofile, Bom::Text),
        (File::Zshrc, Bom::Text),
        (File::Zlogin, Bom::Text),
        (File::Profile, Bom::Text),
        (File::Bashrc, Bom::Text),
        (File::Fish, Bom::Mark),
        (File::Pwsh, Bom::Mark),
        (File::PwshLegacy, Bom::Mark),
        (File::Gitconfig, Bom::Mark),
    ] {
        assert_eq!(file.bom(), bom, "{file:?}");
    }
}

#[test]
fn a_utf8_bom_stays_at_byte_zero_and_the_block_goes_after_it() {
    let ed = |existing: Option<&[u8]>, want| ed_as(Bom::Mark, existing, want);
    // No marker: the block after the BOM, the user's first line unchanged after the block.
    let file = [BOM, b"Set-Alias zz Get-Date\r\n"].concat();
    let written = write_of(ed(Some(&file), Some("a\n")));
    assert_eq!(
        written,
        [BOM, blk("a\n").as_bytes(), b"Set-Alias zz Get-Date\r\n"].concat()
    );
    assert_eq!(
        ed(Some(&written), Some("a\n")),
        Edit::Keep,
        "BEGIN matched after the BOM"
    );
    assert_eq!(ed(Some(&written), None), Edit::Write(file.clone()));
    assert_eq!(ed(Some(&file), None), Edit::Keep);
    // A managed file re-saved with a BOM: its block is found, replaced and removed.
    let resaved = [BOM, blk("a\n").as_bytes(), b"mine\n"].concat();
    assert_eq!(
        ed(Some(&resaved), Some("b\n")),
        Edit::Write([BOM, blk("b\n").as_bytes(), b"mine\n"].concat())
    );
    assert_eq!(
        ed(Some(&resaved), None),
        Edit::Write([BOM, b"mine\n"].concat())
    );
    // Only a block after the BOM: the file goes, as one with only the block does.
    let only = [BOM, blk("a\n").as_bytes(), b"\r\n"].concat();
    assert_eq!(ed(Some(&only), None), Edit::Delete);
    // A BOM anywhere but byte 0 is the user's bytes.
    let later = [b"x\n", BOM].concat();
    assert_eq!(
        write_of(ed(Some(&later), Some("a\n"))),
        [blk("a\n").as_bytes(), later.as_slice()].concat()
    );
}

#[test]
fn a_utf8_bom_of_a_shell_file_is_its_first_bytes_and_the_block_goes_before_it() {
    let ed = |existing: Option<&[u8]>, want| ed_as(Bom::Text, existing, want);
    // No marker: the block first, then every byte of the file, the BOM included (the user's
    // first line reads as it did, and the block's lines parse).
    let file = [BOM, b"echo first\n"].concat();
    let written = write_of(ed(Some(&file), Some("a\n")));
    assert_eq!(written, [blk("a\n").as_bytes(), file.as_slice()].concat());
    assert_eq!(ed(Some(&written), Some("a\n")), Edit::Keep);
    assert_eq!(ed(Some(&written), None), Edit::Write(file.clone()));
    assert_eq!(ed(Some(&file), None), Edit::Keep);
    // A BOM and only white space after the block is the user's: kept, not deleted.
    let only = [blk("a\n").as_bytes(), BOM, b"\n"].concat();
    assert_eq!(ed(Some(&only), None), Edit::Write([BOM, b"\n"].concat()));
    // A BOM + BEGIN first line is not a marker line: the END after it has no BEGIN.
    let resaved = [BOM, blk("a\n").as_bytes(), b"mine\n"].concat();
    assert_eq!(ed(Some(&resaved), Some("b\n")), Edit::Damaged);
    assert_eq!(ed(Some(&resaved), None), Edit::Damaged);
}

#[test]
fn a_utf16_file_gets_no_block() {
    for bom in [Bom::Mark, Bom::Text] {
        for file in [
            &b"\xff\xfeS\x00e\x00t\x00\r\x00\n\x00"[..],
            b"\xfe\xff\x00S\x00e\x00t\x00\n",
            b"\xff\xfe",
        ] {
            assert_eq!(
                ed_as(bom, Some(file), Some("a\n")),
                Edit::Utf16,
                "{bom:?} {file:?}"
            );
            assert_eq!(ed_as(bom, Some(file), None), Edit::Keep, "{bom:?} {file:?}");
        }
    }
}

#[test]
fn damaged_markers_are_never_repaired() {
    let b = format!("{B}\n");
    let e = format!("{E}\n");
    for file in [
        format!("{b}{b}{e}"),
        format!("{b}{e}{e}"),
        format!("{b}{e}{b}{e}"),
        format!("{e}{b}"),
        format!("a\n{e}b\n{b}"),
        format!("a\n{b}user lines to keep\n"),
        format!("a\n{e}user lines to keep\n"),
        b.clone(),
        e.clone(),
    ] {
        for want in [Some("x\n"), None] {
            assert_eq!(
                ed(Some(file.as_bytes()), want),
                Edit::Damaged,
                "{file:?} {want:?}"
            );
        }
    }
}

// ------------------------------------------------------------------------- the property test

/// splitmix64: reproducible, no dependency.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
}

/// A marker line as `bom` reads the file: for [`Bom::Mark`] after a BOM at byte 0.
fn has_marker_line(bytes: &[u8], bom: Bom) -> bool {
    let bytes = match bom {
        Bom::Mark => bytes.strip_prefix(BOM).unwrap_or(bytes),
        Bom::Text => bytes,
    };
    let (b, e) = (begin("#"), end("#"));
    lines(bytes).iter().any(|l| {
        let t = comparable(&bytes[l.start..l.end]);
        t == b.as_bytes() || t == e.as_bytes()
    })
}

/// Random bytes with no marker line: line ends of both kinds, spaces, the marker's own words in
/// pieces, invalid UTF-8, NUL, a UTF-8 BOM (at the start too); never a UTF-16 BOM first, which
/// gets no block. "No marker line" as `bom` reads the file.
fn random_file(rng: &mut Rng, bom: Bom) -> Vec<u8> {
    const PIECES: [&[u8]; 17] = [
        b"\xEF\xBB\xBF",
        b"a",
        b"export X=1",
        b"\n",
        b"\n",
        b"\r\n",
        b"\r",
        b" ",
        b"\t",
        b"#",
        b"# >>> luneterm profile",
        b"shared from your home >>>",
        b"# <<< luneterm profile: shared from your home <<<x",
        b"\xff\xfe",
        b"\xc3",
        b"\x00",
        b"# >>> luneterm profile: shared from your home >>>",
    ];
    loop {
        let mut out = Vec::new();
        for _ in 0..rng.below(24) {
            out.extend_from_slice(PIECES[rng.below(PIECES.len())]);
        }
        if !has_marker_line(&out, bom) && !out.starts_with(b"\xff\xfe") {
            return out;
        }
    }
}

const DEFAULT_SEEDS: u64 = 300;

/// Only ASCII white space (after a UTF-8 BOM at byte 0, for [`Bom::Mark`]): what is left is
/// deleted.
fn is_blank(bytes: &[u8], bom: Bom) -> bool {
    match bom {
        Bom::Mark => bytes.strip_prefix(BOM).unwrap_or(bytes),
        Bom::Text => bytes,
    }
    .iter()
    .all(u8::is_ascii_whitespace)
}

#[test]
fn insert_then_remove_gives_the_bytes_back_and_inserting_twice_changes_nothing() {
    let seeds = std::env::var("LUNETERM_BLOCKS_FUZZ_SEEDS").map_or(DEFAULT_SEEDS, |v| {
        v.parse().expect("LUNETERM_BLOCKS_FUZZ_SEEDS is a number")
    });
    for bom in [Bom::Mark, Bom::Text] {
        property(seeds, bom);
    }
}

/// The property test under one BOM mode.
fn property(seeds: u64, bom: Bom) {
    let ed = |existing: Option<&[u8]>, want| ed_as(bom, existing, want);
    let (mut deleted, mut mid, mut bom_first) = (0, 0, 0);
    for seed in 0..seeds {
        let mut rng = Rng(seed);
        let orig = random_file(&mut rng, bom);
        bom_first += usize::from(orig.starts_with(BOM));
        let text = if rng.below(2) == 0 {
            "x\n"
        } else {
            "line one\n\tline two\n"
        };
        let blank = is_blank(&orig, bom);
        let written = write_of(ed(Some(&orig), Some(text)));
        assert_eq!(
            ed(Some(&written), Some(text)),
            Edit::Keep,
            "{bom:?} seed {seed}: twice"
        );
        let removed = ed(Some(&written), None);
        if blank {
            assert_eq!(
                removed,
                Edit::Delete,
                "{bom:?} seed {seed}: only white space left"
            );
            deleted += 1;
        } else {
            assert_eq!(
                removed,
                Edit::Write(orig.clone()),
                "{bom:?} seed {seed}: round trip"
            );
        }
        // A new text replaces the old one, and removing that gives the bytes back too.
        let other = write_of(ed(Some(&written), Some("other\n")));
        assert_ne!(other, written, "{bom:?} seed {seed}");
        assert_eq!(
            ed(Some(&other), Some("other\n")),
            Edit::Keep,
            "{bom:?} seed {seed}"
        );
        let back = ed(Some(&other), None);
        assert_eq!(
            back,
            if blank {
                Edit::Delete
            } else {
                Edit::Write(orig.clone())
            }
        );
        // The block in the middle of a file: the bytes either side stay.
        let mut head = random_file(&mut rng, bom);
        if !head.is_empty() && head.last() != Some(&b'\n') {
            head.push(b'\n');
        }
        let tail = random_file(&mut rng, bom);
        let file = [head.as_slice(), blk(text).as_bytes(), tail.as_slice()].concat();
        if has_marker_line(&[head.as_slice(), tail.as_slice()].concat(), bom) {
            continue;
        }
        assert_eq!(
            ed(Some(&file), Some(text)),
            Edit::Keep,
            "{bom:?} seed {seed}: middle"
        );
        let joined = [head.as_slice(), tail.as_slice()].concat();
        // A BOM is skipped only at byte 0 of the file, that is at the start of `head`, and only
        // by a reader that takes it as a mark.
        let left_blank = if head.starts_with(BOM) {
            is_blank(&joined, bom)
        } else {
            joined.iter().all(u8::is_ascii_whitespace)
        };
        let want = if left_blank {
            Edit::Delete
        } else {
            Edit::Write(joined)
        };
        assert_eq!(
            ed(Some(&file), None),
            want,
            "{bom:?} seed {seed}: middle removal"
        );
        mid += 1;
        // Two blocks are damaged whatever is wanted.
        let two = [file.as_slice(), blk(text).as_bytes()].concat();
        assert_eq!(
            ed(Some(&two), Some(text)),
            Edit::Damaged,
            "{bom:?} seed {seed}"
        );
        assert_eq!(ed(Some(&two), None), Edit::Damaged, "{bom:?} seed {seed}");
    }
    if seeds >= DEFAULT_SEEDS {
        assert!(
            deleted > 0 && mid > seeds / 2 && bom_first > 0,
            "{bom:?}: deleted {deleted}, middle {mid}, BOM first {bom_first}"
        );
    }
}

// --------------------------------------------------------------------------------- the targets

fn rel(t: &Target) -> String {
    t.rel.join("/")
}

#[test]
fn the_targets_of_each_item_on_each_system() {
    let shell: Vec<_> = targets(Item::Shell, Os::Macos).iter().map(rel).collect();
    assert_eq!(
        shell,
        [
            ".zshenv",
            ".zprofile",
            ".zshrc",
            ".zlogin",
            ".profile",
            ".bashrc",
            ".config/fish/config.fish"
        ]
    );
    assert_eq!(
        targets(Item::Shell, Os::Linux),
        targets(Item::Shell, Os::Macos)
    );
    assert!(
        targets(Item::Shell, Os::Windows).is_empty(),
        "no block for Git Bash in v1"
    );
    for os in [Os::Macos, Os::Linux] {
        let p: Vec<_> = targets(Item::Powershell, os).iter().map(rel).collect();
        assert_eq!(p, [".config/powershell/Microsoft.PowerShell_profile.ps1"]);
    }
    let p: Vec<_> = targets(Item::Powershell, Os::Windows)
        .iter()
        .map(rel)
        .collect();
    assert_eq!(
        p,
        [
            "Documents/PowerShell/Microsoft.PowerShell_profile.ps1",
            "Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1"
        ]
    );
    for os in [Os::Macos, Os::Linux, Os::Windows] {
        let g: Vec<_> = targets(Item::Git, os).iter().map(rel).collect();
        assert_eq!(g, [".gitconfig"]);
    }
    // Every target names its own item, and no component is a path of its own.
    for os in [Os::Macos, Os::Linux, Os::Windows] {
        for item in [Item::Shell, Item::Powershell, Item::Git] {
            for t in targets(item, os) {
                assert_eq!(t.item, item);
                assert!(
                    t.rel
                        .iter()
                        .all(|c| !c.is_empty() && !c.contains(['/', '\\']) && *c != "..")
                );
            }
        }
    }
}

// --------------------------------------------------------------------------------- the quoting

#[test]
fn quoting_vectors() {
    let p = |s: &str| PathBuf::from(s);
    // sh and zsh: single quotes, `'` as `'\''`; everything else is literal inside them.
    assert_eq!(quote_sh(&p("/a b")).as_deref(), Ok("'/a b'"));
    assert_eq!(quote_sh(&p("/o'b")).as_deref(), Ok("'/o'\\''b'"));
    assert_eq!(quote_sh(&p("/\"$`\\")).as_deref(), Ok("'/\"$`\\'"));
    assert_eq!(
        quote_sh(&p("/it\u{2019}s")).as_deref(),
        Ok("'/it\u{2019}s'")
    );
    // fish: `\` and `'` are escaped.
    assert_eq!(quote_fish(&p("/o'b")).as_deref(), Ok("'/o\\'b'"));
    assert_eq!(quote_fish(&p("/a\\b")).as_deref(), Ok("'/a\\\\b'"));
    assert_eq!(quote_fish(&p("/\"$`")).as_deref(), Ok("'/\"$`'"));
    assert_eq!(
        quote_fish(&p("/it\u{2019}s")).as_deref(),
        Ok("'/it\u{2019}s'")
    );
    // PowerShell: the four Unicode single quotes are read as `'`, so they are doubled too.
    assert_eq!(quote_pwsh(&p("/o'b")).as_deref(), Ok("'/o''b'"));
    assert_eq!(
        quote_pwsh(&p("/it\u{2019}s")).as_deref(),
        Ok("'/it\u{2019}\u{2019}s'")
    );
    assert_eq!(quote_pwsh(&p("/$a`b\"c")).as_deref(), Ok("'/$a`b\"c'"));
    // git: double quotes, `\` and `"` escaped.
    assert_eq!(quote_git(&p("/a b")).as_deref(), Ok("\"/a b\""));
    assert_eq!(quote_git(&p("/o'b")).as_deref(), Ok("\"/o'b\""));
    assert_eq!(quote_git(&p("C:\\a\"b")).as_deref(), Ok("\"C:\\\\a\\\"b\""));
    assert_eq!(quote_git(&p("/$`")).as_deref(), Ok("\"/$`\""));
}

type Quoter = fn(&Path) -> Result<String, BadPath>;

#[test]
fn a_control_character_or_a_path_that_is_not_utf8_is_refused_by_every_language() {
    let quoters: [Quoter; 4] = [quote_sh, quote_fish, quote_pwsh, quote_git];
    for bad in [
        "/a\nb",
        "/a\rb",
        "/a\tb",
        "/a\0b",
        "/a\u{1b}b",
        "/a\u{1f}b",
        "/a\u{7f}b",
        "\n",
    ] {
        for q in quoters {
            assert_eq!(q(Path::new(bad)), Err(BadPath), "{bad:?}");
        }
    }
    // U+0020 and U+0080 and above are fine.
    for ok in ["/a b", "/a\u{80}b", "/日本"] {
        for q in quoters {
            assert!(q(Path::new(ok)).is_ok(), "{ok:?}");
        }
    }
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let raw = Path::new(OsStr::from_bytes(b"/a\xffb"));
        for q in quoters {
            assert_eq!(q(raw), Err(BadPath));
        }
    }
    // The block text is refused as a whole, for any of the paths it names.
    let good = Path::new("/h");
    let bad = Path::new("/h\n");
    for (home, config) in [(bad, good), (good, bad)] {
        let d = Dirs {
            home,
            config,
            documents: Some(good),
        };
        for file in [
            File::Zshenv,
            File::Zshrc,
            File::Profile,
            File::Bashrc,
            File::Fish,
            File::Pwsh,
            File::Gitconfig,
        ] {
            let uses_config = matches!(file, File::Fish | File::Pwsh | File::Gitconfig);
            let refused = block_text(file, &d, Os::Macos) == Err(BadPath);
            assert!(
                refused || (home == good && !uses_config),
                "{file:?} {home:?} {config:?}"
            );
        }
    }
    // Windows without a Documents folder: no PowerShell block.
    let d = Dirs {
        home: good,
        config: good,
        documents: None,
    };
    assert_eq!(block_text(File::Pwsh, &d, Os::Windows), Err(BadPath));
    assert_eq!(block_text(File::PwshLegacy, &d, Os::Windows), Err(BadPath));
}

// --------------------------------------------------------------------------- the pinned texts

fn quirky_dirs<'a>() -> Dirs<'a> {
    Dirs {
        home: Path::new("/Users/o'brien/a b"),
        config: Path::new("/Users/o'brien/a b/.config"),
        documents: None,
    }
}

fn windows_dirs<'a>() -> Dirs<'a> {
    Dirs {
        home: Path::new("C:\\Users\\o'brien\\a b"),
        config: Path::new("C:\\Users\\o'brien\\a b\\.config"),
        documents: Some(Path::new("D:\\Docs")),
    }
}

#[test]
fn the_zsh_text_is_pinned() {
    let got = block_text(File::Zshrc, &quirky_dirs(), Os::Macos).expect("text");
    assert_eq!(got, ZSHRC);
    // The four zsh files differ in the name of the file only.
    for (file, name) in [
        (File::Zshenv, ".zshenv"),
        (File::Zprofile, ".zprofile"),
        (File::Zlogin, ".zlogin"),
    ] {
        let text = block_text(file, &quirky_dirs(), Os::Macos).expect("text");
        assert_eq!(
            text,
            ZSHRC.replace("/.zshrc\"", &format!("/{name}\"")),
            "{name}"
        );
    }
}

#[test]
fn the_sh_texts_are_pinned() {
    assert_eq!(
        block_text(File::Profile, &quirky_dirs(), Os::Linux).expect("text"),
        PROFILE
    );
    assert_eq!(
        block_text(File::Bashrc, &quirky_dirs(), Os::Linux).expect("text"),
        BASHRC
    );
}

#[test]
fn the_fish_text_is_pinned() {
    assert_eq!(
        block_text(File::Fish, &quirky_dirs(), Os::Linux).expect("text"),
        FISH
    );
}

#[test]
fn the_powershell_texts_are_pinned() {
    assert_eq!(
        block_text(File::Pwsh, &quirky_dirs(), Os::Macos).expect("text"),
        PWSH_UNIX
    );
    assert_eq!(
        block_text(File::Pwsh, &windows_dirs(), Os::Windows).expect("text"),
        PWSH_WIN
    );
    assert_eq!(
        block_text(File::PwshLegacy, &windows_dirs(), Os::Windows).expect("text"),
        PWSH_WIN_LEGACY
    );
}

#[test]
fn the_git_texts_are_pinned() {
    assert_eq!(
        block_text(File::Gitconfig, &quirky_dirs(), Os::Linux).expect("text"),
        GIT
    );
    assert_eq!(
        block_text(File::Gitconfig, &windows_dirs(), Os::Windows).expect("text"),
        GIT_WIN
    );
}

const ZSHRC: &str = r####"_luneterm_real='/Users/o'\''brien/a b'
_luneterm_src="${_LUNETERM_SHARED_ZDOTDIR:-$_luneterm_real}/.zshrc"
if [ -r "$_luneterm_src" ]; then
	_luneterm_home=$HOME
	if (( ${+ZDOTDIR} )); then _luneterm_zd=$ZDOTDIR; _luneterm_zx=${(t)ZDOTDIR}; fi
	HOME=$_luneterm_real
	unset ZDOTDIR
	[[ -n ${_LUNETERM_SHARED_ZDOTDIR-} ]] && ZDOTDIR=$_LUNETERM_SHARED_ZDOTDIR
	. "$_luneterm_src"
	[[ -n ${ZDOTDIR-} ]] && typeset -g _LUNETERM_SHARED_ZDOTDIR=$ZDOTDIR
	HOME=$_luneterm_home
	if (( ${+_luneterm_zd} )); then
		if [[ $_luneterm_zx == *export* ]]; then export ZDOTDIR=$_luneterm_zd
		else typeset +x ZDOTDIR; ZDOTDIR=$_luneterm_zd; fi
	else unset ZDOTDIR; fi
	unset _luneterm_home _luneterm_zd _luneterm_zx
	if [[ ${HISTFILE-} == "$_luneterm_real"/* && $HISTFILE != "$HOME"/* ]]; then HISTFILE=$HOME${HISTFILE#"$_luneterm_real"}; fi
fi
unset _luneterm_src _luneterm_real
"####;

const PROFILE: &str = r####"_luneterm_real='/Users/o'\''brien/a b'
_luneterm_src=
if [ -n "${BASH_VERSION-}" ]; then
	for _luneterm_f in "$_luneterm_real/.bash_profile" "$_luneterm_real/.bash_login" "$_luneterm_real/.profile"; do
		if [ -r "$_luneterm_f" ]; then _luneterm_src=$_luneterm_f; break; fi
	done
	unset _luneterm_f
elif [ -r "$_luneterm_real/.profile" ]; then
	_luneterm_src=$_luneterm_real/.profile
fi
if [ -n "$_luneterm_src" ]; then
	_luneterm_home=$HOME
	HOME=$_luneterm_real
	. "$_luneterm_src"
	HOME=$_luneterm_home
	unset _luneterm_home
	case ${HISTFILE-} in "$HOME"/*) ;; "$_luneterm_real"/*) HISTFILE=$HOME${HISTFILE#"$_luneterm_real"} ;; esac
fi
unset _luneterm_src _luneterm_real
"####;

const BASHRC: &str = r####"_luneterm_real='/Users/o'\''brien/a b'
if [ -r "$_luneterm_real/.bashrc" ]; then
	_luneterm_home=$HOME
	HOME=$_luneterm_real
	. "$_luneterm_real/.bashrc"
	HOME=$_luneterm_home
	unset _luneterm_home
	case ${HISTFILE-} in "$HOME"/*) ;; "$_luneterm_real"/*) HISTFILE=$HOME${HISTFILE#"$_luneterm_real"} ;; esac
fi
unset _luneterm_real
"####;

const FISH: &str = r####"if test -r '/Users/o\'brien/a b/.config/fish/config.fish'
	set -l _luneterm_home $HOME
	set -gx HOME '/Users/o\'brien/a b'
	source '/Users/o\'brien/a b/.config/fish/config.fish'
	set -gx HOME $_luneterm_home
end
"####;

const PWSH_UNIX: &str = r####"if (Test-Path -LiteralPath '/Users/o''brien/a b/.config/powershell/Microsoft.PowerShell_profile.ps1') {
	$__lunetermHome = $env:HOME
	$env:HOME = '/Users/o''brien/a b'
	try { Set-Variable -Name HOME -Value '/Users/o''brien/a b' -Force -Scope Global } catch {}
	try { . '/Users/o''brien/a b/.config/powershell/Microsoft.PowerShell_profile.ps1' } finally {
		$env:HOME = $__lunetermHome
		try { Set-Variable -Name HOME -Value $__lunetermHome -Force -Scope Global } catch {}
		Remove-Variable -Name __lunetermHome -ErrorAction SilentlyContinue
	}
}
"####;

const PWSH_WIN: &str = r####"if (Test-Path -LiteralPath 'D:\Docs\PowerShell\Microsoft.PowerShell_profile.ps1') {
	$__lunetermHome = $env:HOME
	$__lunetermProfile = $env:USERPROFILE
	$env:HOME = 'C:\Users\o''brien\a b'
	$env:USERPROFILE = 'C:\Users\o''brien\a b'
	try { Set-Variable -Name HOME -Value 'C:\Users\o''brien\a b' -Force -Scope Global } catch {}
	try { . 'D:\Docs\PowerShell\Microsoft.PowerShell_profile.ps1' } finally {
		$env:HOME = $__lunetermHome
		$env:USERPROFILE = $__lunetermProfile
		try { Set-Variable -Name HOME -Value $__lunetermHome -Force -Scope Global } catch {}
		Remove-Variable -Name __lunetermHome, __lunetermProfile -ErrorAction SilentlyContinue
	}
}
"####;

const PWSH_WIN_LEGACY: &str = r####"if (Test-Path -LiteralPath 'D:\Docs\WindowsPowerShell\Microsoft.PowerShell_profile.ps1') {
	$__lunetermHome = $env:HOME
	$__lunetermProfile = $env:USERPROFILE
	$env:HOME = 'C:\Users\o''brien\a b'
	$env:USERPROFILE = 'C:\Users\o''brien\a b'
	try { Set-Variable -Name HOME -Value 'C:\Users\o''brien\a b' -Force -Scope Global } catch {}
	try { . 'D:\Docs\WindowsPowerShell\Microsoft.PowerShell_profile.ps1' } finally {
		$env:HOME = $__lunetermHome
		$env:USERPROFILE = $__lunetermProfile
		try { Set-Variable -Name HOME -Value $__lunetermHome -Force -Scope Global } catch {}
		Remove-Variable -Name __lunetermHome, __lunetermProfile -ErrorAction SilentlyContinue
	}
}
"####;

const GIT: &str = r####"[include]
	path = "/Users/o'brien/a b/.gitconfig"
	path = "/Users/o'brien/a b/.config/git/config"
"####;

const GIT_WIN: &str = r####"[include]
	path = "C:\\Users\\o'brien\\a b\\.gitconfig"
	path = "C:\\Users\\o'brien\\a b\\.config\\git\\config"
"####;

// ------------------------------------------------------------------- the shells that are there

/// A scratch directory that did not exist; removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("luneterm-blocks-{}-{tag}", std::process::id()));
        assert!(!dir.exists(), "{} already exists", dir.display());
        fs::create_dir_all(&dir).expect("scratch dir");
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The first of `names` found in the usual directories, as an absolute path.
fn find(names: &[&str]) -> Option<PathBuf> {
    let dirs = ["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"];
    names
        .iter()
        .flat_map(|n| dirs.iter().map(move |d| PathBuf::from(d).join(n)))
        .find(|p| p.is_file())
}

fn dirs_of<'a>(home: &'a Path, config: &'a Path) -> Dirs<'a> {
    Dirs {
        home,
        config,
        documents: None,
    }
}

#[test]
fn every_shell_text_parses_in_the_shells_that_are_installed() {
    let s = Scratch::new("syntax");
    let home = s.0.join("o'brien home");
    let config = home.join(".config");
    let d = dirs_of(&home, &config);
    // (shell, its no-execute flag, the files it reads)
    let cases: [(&[&str], &[&str], &[File]); 5] = [
        (
            &["zsh"],
            &["-n"],
            &[
                File::Zshenv,
                File::Zprofile,
                File::Zshrc,
                File::Zlogin,
                File::Profile,
                File::Bashrc,
            ],
        ),
        (&["bash"], &["-n"], &[File::Profile, File::Bashrc]),
        (&["dash"], &["-n"], &[File::Profile, File::Bashrc]),
        (&["sh"], &["-n"], &[File::Profile, File::Bashrc]),
        (&["fish"], &["--no-execute"], &[File::Fish]),
    ];
    for (names, flags, files) in cases {
        let Some(shell) = find(names) else {
            println!("not run: {}", names[0]);
            continue;
        };
        for file in files {
            let text = block_text(*file, &d, Os::Linux).expect("text");
            let path = s.0.join(format!("{file:?}.sh"));
            fs::write(&path, &text).expect("write");
            let out = Command::new(&shell)
                .args(flags)
                .arg(&path)
                .output()
                .expect("run");
            assert!(
                out.status.success(),
                "{} {file:?}: {}",
                names[0],
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

/// Runs `shell args` with a clean environment and `HOME` at `home`; its stdout.
fn run(shell: &Path, args: &[&str], home: &Path, extra: &[(&str, &Path)]) -> String {
    let mut cmd = Command::new(shell);
    cmd.args(args)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "dumb");
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A fake real home and a fake profile home; the shared file prints the `HOME` it sees and sets a
/// history file under it. Nothing of the true home is read or linked.
struct Homes {
    _scratch: Scratch,
    real: PathBuf,
    config: PathBuf,
    profile: PathBuf,
}

fn homes(tag: &str, real_file: &str, shared: &str) -> Homes {
    let scratch = Scratch::new(tag);
    let real = scratch.0.join("real o'home");
    let profile = scratch.0.join("profile");
    fs::create_dir_all(&real).expect("real");
    fs::create_dir_all(&profile).expect("profile");
    fs::write(real.join(real_file), shared).expect("shared file");
    let config = real.join(".config");
    Homes {
        _scratch: scratch,
        real,
        config,
        profile,
    }
}

const SHARED: &str =
    "echo \"shared:$HOME\"\nHISTFILE=\"$HOME/.the_history\"\nexport FROM_SHARED=yes\n";

fn assert_semantics(out: &str, h: &Homes, shell: &str) {
    let real = h.real.display();
    let profile = h.profile.display();
    let line = |s: String| out.lines().any(|l| l == s);
    assert!(
        line(format!("shared:{real}")),
        "{shell}: the shared file saw a different HOME"
    );
    assert!(line(format!("after:{profile}")), "{shell}: HOME afterwards");
    assert!(
        line(format!("hist:{profile}/.the_history")),
        "{shell}: HISTFILE moved"
    );
    assert!(
        line("from:yes".to_owned()),
        "{shell}: what the shared file exported stays"
    );
    assert!(
        !out.lines().any(|l| l.starts_with("leak:") && l != "leak:"),
        "{shell}: a _luneterm name is left defined"
    );
}

#[test]
fn the_zsh_block_gives_the_shared_file_the_real_home_and_takes_it_back() {
    let Some(zsh) = find(&["zsh"]) else {
        println!("not run: zsh");
        return;
    };
    let h = homes("zsh", ".zshrc", SHARED);
    let d = dirs_of(&h.real, &h.config);
    fs::write(
        h.profile.join(".zshrc"),
        block_text(File::Zshrc, &d, Os::Macos).expect("text"),
    )
    .expect("rc");
    let out = run(
        &zsh,
        &[
            "-i",
            "-c",
            "echo \"after:$HOME\"; echo \"hist:$HISTFILE\"; echo \"from:$FROM_SHARED\"; echo \"leak:${(k)parameters[(I)_luneterm*]}\"; echo \"zd:${+ZDOTDIR}\"",
        ],
        &h.profile,
        &[],
    );
    assert_semantics(&out, &h, "zsh");
    assert!(
        out.lines().any(|l| l == "zd:0"),
        "ZDOTDIR stays unset: {out}"
    );
}

#[test]
fn the_zsh_block_keeps_zdotdir_and_its_export_state() {
    let Some(zsh) = find(&["zsh"]) else {
        println!("not run: zsh");
        return;
    };
    let h = homes("zsh-zd", ".zshrc", SHARED);
    let d = dirs_of(&h.real, &h.config);
    fs::write(
        h.profile.join(".zshrc"),
        block_text(File::Zshrc, &d, Os::Macos).expect("text"),
    )
    .expect("rc");
    // The shell was started with an exported ZDOTDIR (the profile home, as Luneterm's wrappers
    // leave it): it is the same, and exported, afterwards.
    let out = run(
        &zsh,
        &[
            "-i",
            "-c",
            "echo \"zd:$ZDOTDIR\"; /usr/bin/env | /usr/bin/grep '^ZDOTDIR=' | /usr/bin/sed 's/^/env:/'",
        ],
        &h.profile,
        &[("ZDOTDIR", h.profile.as_path())],
    );
    assert!(
        out.lines()
            .any(|l| l == format!("zd:{}", h.profile.display())),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l == format!("env:ZDOTDIR={}", h.profile.display())),
        "{out}"
    );
}

#[test]
fn the_bash_block_gives_the_shared_file_the_real_home_and_takes_it_back() {
    let Some(bash) = find(&["bash"]) else {
        println!("not run: bash");
        return;
    };
    let h = homes("bash", ".bashrc", SHARED);
    let d = dirs_of(&h.real, &h.config);
    fs::write(
        h.profile.join(".bashrc"),
        block_text(File::Bashrc, &d, Os::Linux).expect("text"),
    )
    .expect("rc");
    let out = run(
        &bash,
        &[
            "-i",
            "-c",
            "echo \"after:$HOME\"; echo \"hist:$HISTFILE\"; echo \"from:$FROM_SHARED\"; echo \"leak:$(compgen -v | grep -c '^_luneterm' | sed 's/^0$//')\"",
        ],
        &h.profile,
        &[],
    );
    assert_semantics(&out, &h, "bash");
}

#[test]
fn the_profile_block_loads_the_real_profile_in_sh_and_the_first_bash_file_in_bash() {
    let probe = "echo \"after:$HOME\"; echo \"hist:$HISTFILE\"; echo \"from:$FROM_SHARED\"; echo \"leak:$(set | grep -c '^_luneterm' | sed 's/^0$//')\"";
    // dash and sh read .profile of a login shell.
    for names in [&["dash"][..], &["sh"][..]] {
        let Some(sh) = find(names) else {
            println!("not run: {}", names[0]);
            continue;
        };
        let h = homes(&format!("profile-{}", names[0]), ".profile", SHARED);
        let d = dirs_of(&h.real, &h.config);
        fs::write(
            h.profile.join(".profile"),
            block_text(File::Profile, &d, Os::Linux).expect("text"),
        )
        .expect("rc");
        let out = run(&sh, &["-l", "-c", probe], &h.profile, &[]);
        assert_semantics(&out, &h, names[0]);
    }
    // bash prefers the real .bash_profile over the real .profile.
    let Some(bash) = find(&["bash"]) else {
        println!("not run: bash");
        return;
    };
    let h = homes("profile-bash", ".bash_profile", SHARED);
    fs::write(h.real.join(".profile"), "echo \"wrong:profile\"\n").expect("decoy");
    let d = dirs_of(&h.real, &h.config);
    fs::write(
        h.profile.join(".profile"),
        block_text(File::Profile, &d, Os::Linux).expect("text"),
    )
    .expect("rc");
    let out = run(&bash, &["-l", "-c", probe], &h.profile, &[]);
    assert_semantics(&out, &h, "bash -l");
    assert!(!out.contains("wrong:profile"), "{out}");
}

/// Like `homes()`, but the profile home sits inside the real home, as the default
/// `~/.luneterm/profiles/<id>/home` does.
fn nested_homes(tag: &str, real_file: &str, shared: &str) -> Homes {
    let mut h = homes(tag, real_file, shared);
    h.profile = h
        .real
        .join(".luneterm")
        .join("profiles")
        .join("p")
        .join("home");
    fs::create_dir_all(&h.profile).expect("nested profile");
    h
}

/// What a shell's `/etc/zshrc` does on macOS: a `HISTFILE` already in the profile home, set
/// before the block runs (variant b), against the shared file setting it under the real home
/// (variant a). Both end at `<profile>/.the_history`, never doubled.
fn nested_shared_files(profile_in_real: &Path) -> [String; 2] {
    let a = SHARED.to_owned();
    let b = format!(
        "echo \"shared:$HOME\"\nHISTFILE=\"{}/.the_history\"\nexport FROM_SHARED=yes\n",
        profile_in_real.display()
    );
    [a, b]
}

/// Runs one block text in a profile home nested inside the real home, for both HISTFILE variants.
fn nested_histfile_case(
    shell: &Path,
    args: &[&str],
    label: &str,
    real_file: &str,
    file: File,
    os: Os,
    extra_real: Option<(&str, &str)>,
) {
    for (i, tag) in ["a", "b"].into_iter().enumerate() {
        let h = nested_homes(&format!("nested-{label}-{tag}"), real_file, "");
        let shared = &nested_shared_files(&h.profile)[i];
        fs::write(h.real.join(real_file), shared).expect("shared file");
        if let Some((name, body)) = extra_real {
            fs::write(h.real.join(name), body).expect("decoy");
        }
        let d = dirs_of(&h.real, &h.config);
        let rc = match file {
            File::Zshrc => ".zshrc",
            File::Bashrc => ".bashrc",
            _ => ".profile",
        };
        fs::write(h.profile.join(rc), block_text(file, &d, os).expect("text")).expect("rc");
        let probe = if label.starts_with("zsh") {
            "echo \"after:$HOME\"; echo \"hist:$HISTFILE\"; echo \"from:$FROM_SHARED\"; echo \"leak:${(k)parameters[(I)_luneterm*]}\""
        } else {
            "echo \"after:$HOME\"; echo \"hist:$HISTFILE\"; echo \"from:$FROM_SHARED\"; echo \"leak:$(set | grep -c '^_luneterm' | sed 's/^0$//')\""
        };
        let mut a = args.to_vec();
        a.push(probe);
        let out = run(shell, &a, &h.profile, &[]);
        assert_semantics(&out, &h, &format!("{label} nested variant {tag}"));
    }
}

#[test]
fn a_profile_home_inside_the_real_home_keeps_its_history_file_in_zsh() {
    let Some(zsh) = find(&["zsh"]) else {
        println!("not run: zsh");
        return;
    };
    nested_histfile_case(
        &zsh,
        &["-i", "-c"],
        "zsh",
        ".zshrc",
        File::Zshrc,
        Os::Macos,
        None,
    );
}

#[test]
fn a_profile_home_inside_the_real_home_keeps_its_history_file_in_bash() {
    let Some(bash) = find(&["bash"]) else {
        println!("not run: bash");
        return;
    };
    nested_histfile_case(
        &bash,
        &["-i", "-c"],
        "bash",
        ".bashrc",
        File::Bashrc,
        Os::Linux,
        None,
    );
}

#[test]
fn a_profile_home_inside_the_real_home_keeps_its_history_file_in_the_profile_block() {
    for names in [&["dash"][..], &["sh"][..]] {
        let Some(sh) = find(names) else {
            println!("not run: {}", names[0]);
            continue;
        };
        nested_histfile_case(
            &sh,
            &["-l", "-c"],
            &format!("profile-{}", names[0]),
            ".profile",
            File::Profile,
            Os::Linux,
            None,
        );
    }
    let Some(bash) = find(&["bash"]) else {
        println!("not run: bash");
        return;
    };
    nested_histfile_case(
        &bash,
        &["-l", "-c"],
        "profile-bash",
        ".bash_profile",
        File::Profile,
        Os::Linux,
        Some((".profile", "echo \"wrong:profile\"\n")),
    );
}

#[test]
fn a_real_file_that_is_missing_makes_every_block_do_nothing_and_succeed() {
    // No real files at all: status 0, no output, HOME untouched.
    let probe = "echo \"after:$HOME\"; echo \"status\"";
    let cases: [(&[&str], &[&str], File); 4] = [
        (&["zsh"], &["-i", "-c"], File::Zshrc),
        (&["bash"], &["-i", "-c"], File::Bashrc),
        (&["dash"], &["-l", "-c"], File::Profile),
        (&["bash"], &["-l", "-c"], File::Profile),
    ];
    for (names, flags, file) in cases {
        let Some(shell) = find(names) else {
            println!("not run: {}", names[0]);
            continue;
        };
        let h = homes(&format!("missing-{}-{file:?}", names[0]), ".unrelated", "");
        let d = dirs_of(&h.real, &h.config);
        let name = target_name(file);
        fs::write(
            h.profile.join(name),
            block_text(file, &d, Os::Linux).expect("text"),
        )
        .expect("rc");
        let mut args = flags.to_vec();
        args.push(probe);
        let out = run(&shell, &args, &h.profile, &[]);
        assert_eq!(
            out,
            format!("after:{}\nstatus\n", h.profile.display()),
            "{}",
            names[0]
        );
    }
}

fn target_name(file: File) -> &'static str {
    match file {
        File::Zshrc => ".zshrc",
        File::Bashrc => ".bashrc",
        File::Profile => ".profile",
        _ => unreachable!(),
    }
}

#[test]
fn the_git_block_includes_the_real_files_first_so_the_profiles_own_settings_win() {
    let Some(git) = find(&["git"]) else {
        println!("not run: git");
        return;
    };
    let h = homes(
        "git",
        ".gitconfig",
        "[user]\n\tname = Real Name\n\temail = real@example.com\n",
    );
    let d = dirs_of(&h.real, &h.config);
    let block_file = block_text(File::Gitconfig, &d, Os::Linux).expect("text");
    let ask = |home: &Path, key: &str| {
        // In the home, not the checkout: a worktree's `.git` names a directory a container does
        // not have, and git then fails before it reads any config.
        let out = Command::new(&git)
            .args(["config", "--global", "--includes", "--get", key])
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    // Shared: the real name is read.
    fs::write(h.profile.join(".gitconfig"), blk(&block_file)).expect("write");
    assert_eq!(ask(&h.profile, "user.name"), "Real Name");
    // The profile's own setting, below the block, wins.
    fs::write(
        h.profile.join(".gitconfig"),
        format!("{}[user]\n\tname = Profile Name\n", blk(&block_file)),
    )
    .expect("write");
    assert_eq!(ask(&h.profile, "user.name"), "Profile Name");
    assert_eq!(ask(&h.profile, "user.email"), "real@example.com");
    // Not shared: nothing.
    fs::write(h.profile.join(".gitconfig"), "").expect("write");
    assert_eq!(ask(&h.profile, "user.name"), "");
}
