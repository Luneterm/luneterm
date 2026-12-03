//! Managed blocks (plan "profiles", D1, D2, D9): the text Luneterm puts into a dotfile inside a
//! profile's home so that file loads the real one.
//!
//! **Boundary: this module generates text that the user's shells execute, and decides which bytes
//! of a user's dotfile change.** It is pure (no file system): [`edit`] works on bytes, [`targets`]
//! is the table of files per sharing item and system, [`block_text`] is the text of one block, and
//! the `quote_*` functions are the one quoting of each language. A path that has a control
//! character, or is not UTF-8, is refused ([`BadPath`]) before any text is made, so a path can
//! never end a line or a quote early.
//!
//! A block is [`begin`], one comment line, the text, [`end`], each ending in `\n`. Only the two
//! marker lines are a format kept for good (D9); the text between them is rewritten at every
//! spawn and toggle. A file with a damaged pair of markers is never repaired ([`Edit::Damaged`]).
//!
//! The shell texts are indented with tabs, as `shell_integration/scripts` are: the editor compares
//! a block byte for byte, so any change of the text rewrites the file once, and a stable text is
//! [`Edit::Keep`].

use std::path::Path;

use crate::shell_integration::pwsh_literal;
use crate::spawn::Os;

/// The comment prefix of every v1 target.
pub const COMMENT_PREFIX: &str = "#";

/// The words of the two marker lines, after the prefix and a space.
const BEGIN_WORDS: &str = ">>> luneterm profile: shared from your home >>>";
const END_WORDS: &str = "<<< luneterm profile: shared from your home <<<";
/// The comment line under BEGIN.
const NOTE: &str = "Managed by Luneterm (Settings > Profiles). This block is rewritten; put your own lines below it.";

/// The first marker line, without its line end.
pub fn begin(prefix: &str) -> String {
    format!("{prefix} {BEGIN_WORDS}")
}

/// The last marker line, without its line end.
pub fn end(prefix: &str) -> String {
    format!("{prefix} {END_WORDS}")
}

/// The whole block for `text` (the lines between the note and END; a missing final line end is
/// added), each line ending in `\n`.
pub fn block(prefix: &str, text: &str) -> String {
    let mut out = format!("{}\n{prefix} {NOTE}\n{text}", begin(prefix));
    if !text.is_empty() && !text.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&end(prefix));
    out.push('\n');
    out
}

// ------------------------------------------------------------------------------------ the editor

/// What to do with a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// The file stands as it is (also: there is no file and no block is wanted).
    Keep,
    /// The file is to have exactly these bytes.
    Write(Vec<u8>),
    /// The file held nothing but the block (and white space): remove it.
    Delete,
    /// The markers are not one BEGIN followed by one END. Nothing is changed, whatever is wanted.
    Damaged,
    /// A block is wanted in a UTF-16 file (a BOM `FF FE` or `FE FF` first), which ASCII lines
    /// would make unreadable. Nothing is changed.
    Utf16,
}

/// How the reader of a file takes a UTF-8 BOM at its byte 0 (review F12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bom {
    /// As an encoding mark, not text: PowerShell, git and fish skip it (fish since 2.x, issue
    /// 1518). The rules of [`edit`] apply to the bytes after it, the block goes after it, and a
    /// BEGIN after it is matched.
    Mark,
    /// As the first bytes of the first line: zsh, bash, sh and dash read it as part of the first
    /// word, so a BOM + BEGIN line would be a parse error and stop the whole file. A BOM is then
    /// the user's bytes like any others: the block goes before it, and a BOM + BEGIN line is not a
    /// marker line.
    Text,
}

impl File {
    /// How this file's reader takes a UTF-8 BOM at byte 0.
    pub fn bom(self) -> Bom {
        match self {
            File::Zshenv
            | File::Zprofile
            | File::Zshrc
            | File::Zlogin
            | File::Profile
            | File::Bashrc => Bom::Text,
            File::Fish | File::Pwsh | File::PwshLegacy | File::Gitconfig => Bom::Mark,
        }
    }
}

/// One line of a file: where it starts, where its content ends (before the `\n`) and where the
/// next line starts.
#[derive(Clone, Copy)]
struct Line {
    start: usize,
    end: usize,
    next: usize,
}

fn lines(bytes: &[u8]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        match bytes[start..].iter().position(|&b| b == b'\n') {
            Some(at) => {
                out.push(Line {
                    start,
                    end: start + at,
                    next: start + at + 1,
                });
                start += at + 1;
            }
            None => {
                out.push(Line {
                    start,
                    end: bytes.len(),
                    next: bytes.len(),
                });
                break;
            }
        }
    }
    out
}

/// A line as compared with a marker: one trailing `\r` cut, then trailing spaces and tabs.
fn comparable(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let keep = line
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map_or(0, |at| at + 1);
    &line[..keep]
}

/// What a file becomes: `want` is the text of the block (`None`: no block). `existing` is the
/// file's bytes (`None`: no file). Bytes outside the block are never changed, whatever their
/// encoding or line ends.
///
/// - no file: a wanted block is written, otherwise nothing;
/// - no marker line: a wanted block goes first, before the file's bytes; otherwise nothing;
/// - one BEGIN followed later by one END: a wanted block replaces the lines from BEGIN to END
///   (the line end after END stays), or nothing when they are equal; without `want` those lines
///   and the one line break after END are removed, and the file is deleted when only ASCII white
///   space (after a UTF-8 BOM, if any, for [`Bom::Mark`]) is left;
/// - anything else (two BEGINs, an END first, a BEGIN with no END): [`Edit::Damaged`].
///
/// `bom` is how the file's reader takes a UTF-8 BOM at byte 0. [`Bom::Mark`]: the BOM is outside
/// the block, the rules apply to the bytes after it, and it stays first in a written file (so it
/// never lands at the start of the user's first line, and a file re-saved with a BOM still has
/// its BEGIN matched). [`Bom::Text`]: the BOM is one of the file's bytes, so a block goes before
/// it as before any other bytes (a BOM + BEGIN first line would stop a shell reading the file at
/// all). A file that starts with a UTF-16 BOM gets no block, whatever `bom` is
/// ([`Edit::Utf16`] when one is wanted; it cannot hold a marker line, so without `want` it is
/// kept).
pub fn edit(existing: Option<&[u8]>, want: Option<&str>, prefix: &str, bom: Bom) -> Edit {
    let new_block = want.map(|text| block(prefix, text));
    let Some(bytes) = existing else {
        return match new_block {
            Some(b) => Edit::Write(b.into_bytes()),
            None => Edit::Keep,
        };
    };
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return match new_block {
            Some(_) => Edit::Utf16,
            None => Edit::Keep,
        };
    }
    if bom == Bom::Mark
        && let Some(rest) = bytes.strip_prefix(UTF8_BOM)
    {
        return match edit_text(rest, new_block, prefix) {
            Edit::Write(after) => Edit::Write([UTF8_BOM, after.as_slice()].concat()),
            other => other,
        };
    }
    edit_text(bytes, new_block, prefix)
}

/// The byte order mark of UTF-8.
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// [`edit`] over a file's bytes after any BOM, with the block already built.
fn edit_text(bytes: &[u8], new_block: Option<String>, prefix: &str) -> Edit {
    let (begin, end) = (begin(prefix), end(prefix));
    let mut begins = Vec::new();
    let mut ends = Vec::new();
    for line in lines(bytes) {
        let text = comparable(&bytes[line.start..line.end]);
        if text == begin.as_bytes() {
            begins.push(line);
        } else if text == end.as_bytes() {
            ends.push(line);
        }
    }
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => match new_block {
            Some(b) => {
                let mut out = b.into_bytes();
                out.extend_from_slice(bytes);
                Edit::Write(out)
            }
            None => Edit::Keep,
        },
        ([first], [last]) if first.start < last.start => {
            let start = first.start;
            match new_block {
                Some(b) => {
                    // The `\r` of a CRLF line end after END is not part of the block.
                    let mut stop = last.end;
                    if stop > last.start && bytes[stop - 1] == b'\r' {
                        stop -= 1;
                    }
                    let wanted = b.strip_suffix('\n').unwrap_or(b.as_str()).as_bytes();
                    if &bytes[start..stop] == wanted {
                        return Edit::Keep;
                    }
                    let mut out = bytes[..start].to_vec();
                    out.extend_from_slice(wanted);
                    out.extend_from_slice(&bytes[stop..]);
                    Edit::Write(out)
                }
                None => {
                    let mut rest = bytes[..start].to_vec();
                    rest.extend_from_slice(&bytes[last.next..]);
                    if rest.iter().all(u8::is_ascii_whitespace) {
                        Edit::Delete
                    } else {
                        Edit::Write(rest)
                    }
                }
            }
        }
        _ => Edit::Damaged,
    }
}

// ------------------------------------------------------------------------------------- quoting

/// A path that cannot be quoted: it holds a control character (below U+0020, or U+007F), or is
/// not UTF-8. The item it was for is then unavailable and nothing is written for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPath;

/// `path` as text, when it has no control character.
pub(super) fn text_of(path: &Path) -> Result<&str, BadPath> {
    let text = path.to_str().ok_or(BadPath)?;
    if text.chars().any(|c| c < '\u{20}' || c == '\u{7f}') {
        return Err(BadPath);
    }
    Ok(text)
}

/// A POSIX sh and zsh word for `path`: single quotes, a `'` inside as `'\''`.
pub fn quote_sh(path: &Path) -> Result<String, BadPath> {
    Ok(format!("'{}'", text_of(path)?.replace('\'', "'\\''")))
}

/// A fish word for `path`: single quotes, where `\` and `'` are escaped with a `\`.
pub fn quote_fish(path: &Path) -> Result<String, BadPath> {
    let text = text_of(path)?.replace('\\', "\\\\").replace('\'', "\\'");
    Ok(format!("'{text}'"))
}

/// A PowerShell single-quoted literal for `path` ([`pwsh_literal`]).
pub fn quote_pwsh(path: &Path) -> Result<String, BadPath> {
    Ok(pwsh_literal(text_of(path)?))
}

/// A git config double-quoted value for `path`: `\` and `"` escaped with a `\`.
pub fn quote_git(path: &Path) -> Result<String, BadPath> {
    let text = text_of(path)?.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{text}\""))
}

// -------------------------------------------------------------------------------------- targets

/// What a profile can share through a file in its home. Cloud has no file (D5): it is a set of
/// environment variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// The shell startup files (macOS and Linux only, D22).
    Shell,
    Powershell,
    Git,
}

/// The file a block is written for, which decides its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    Zshenv,
    Zprofile,
    Zshrc,
    Zlogin,
    /// `.profile`: POSIX sh, read by dash and by bash.
    Profile,
    Bashrc,
    Fish,
    /// PowerShell 7's profile: `~/.config/powershell/` on Unix, `Documents\PowerShell\` on Windows.
    Pwsh,
    /// Windows PowerShell 5's profile: `Documents\WindowsPowerShell\`. Windows only.
    PwshLegacy,
    Gitconfig,
}

/// One file of a profile's home that may hold a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub item: Item,
    pub file: File,
    /// Where it is under the profile's home, one component at a time. Static: never built from
    /// input.
    pub rel: &'static [&'static str],
}

const fn target(item: Item, file: File, rel: &'static [&'static str]) -> Target {
    Target { item, file, rel }
}

const SHELL: [Target; 7] = [
    target(Item::Shell, File::Zshenv, &[".zshenv"]),
    target(Item::Shell, File::Zprofile, &[".zprofile"]),
    target(Item::Shell, File::Zshrc, &[".zshrc"]),
    target(Item::Shell, File::Zlogin, &[".zlogin"]),
    target(Item::Shell, File::Profile, &[".profile"]),
    target(Item::Shell, File::Bashrc, &[".bashrc"]),
    target(Item::Shell, File::Fish, &[".config", "fish", "config.fish"]),
];
const PWSH_PROFILE: &str = "Microsoft.PowerShell_profile.ps1";
const PWSH_UNIX: [Target; 1] = [target(
    Item::Powershell,
    File::Pwsh,
    &[".config", "powershell", PWSH_PROFILE],
)];
const PWSH_WINDOWS: [Target; 2] = [
    target(
        Item::Powershell,
        File::Pwsh,
        &["Documents", "PowerShell", PWSH_PROFILE],
    ),
    target(
        Item::Powershell,
        File::PwshLegacy,
        &["Documents", "WindowsPowerShell", PWSH_PROFILE],
    ),
];
const GIT: [Target; 1] = [target(Item::Git, File::Gitconfig, &[".gitconfig"])];

/// The files `item` writes a block into on `os`.
pub fn targets(item: Item, os: Os) -> &'static [Target] {
    match (item, os) {
        (Item::Shell, Os::Macos | Os::Linux) => &SHELL,
        (Item::Shell, Os::Windows) => &[],
        (Item::Powershell, Os::Windows) => &PWSH_WINDOWS,
        (Item::Powershell, _) => &PWSH_UNIX,
        (Item::Git, _) => &GIT,
    }
}

// ----------------------------------------------------------------------------- the block texts

/// The real directories a block points at (D23). Step 5's `RealPaths` provides them.
#[derive(Debug, Clone, Copy)]
pub struct Dirs<'a> {
    pub home: &'a Path,
    /// The real config directory: `XDG_CONFIG_HOME`, else `<home>/.config`.
    pub config: &'a Path,
    /// The real Documents folder (Windows).
    pub documents: Option<&'a Path>,
}

/// `base` and `parts` joined with the separator of `os`, as text (so the result does not depend on
/// the system the code runs on).
fn join(base: &Path, os: Os, parts: &[&str]) -> Result<String, BadPath> {
    let sep = if os == Os::Windows { '\\' } else { '/' };
    let mut out = text_of(base)?.trim_end_matches(sep).to_owned();
    for part in parts {
        out.push(sep);
        out.push_str(part);
    }
    Ok(out)
}

/// The lines between the note and END for `file`, with every real path quoted for its language.
pub fn block_text(file: File, dirs: &Dirs<'_>, os: Os) -> Result<String, BadPath> {
    match file {
        File::Zshenv => zsh_text(".zshenv", dirs),
        File::Zprofile => zsh_text(".zprofile", dirs),
        File::Zshrc => zsh_text(".zshrc", dirs),
        File::Zlogin => zsh_text(".zlogin", dirs),
        File::Profile => profile_text(dirs),
        File::Bashrc => bashrc_text(dirs),
        File::Fish => fish_text(dirs, os),
        File::Pwsh | File::PwshLegacy => pwsh_text(file, dirs, os),
        File::Gitconfig => git_text(dirs, os),
    }
}

/// zsh. The real file runs with the real `HOME` and without the profile's `ZDOTDIR`; afterwards
/// `HOME` and `ZDOTDIR` have the value and export state they had. If the real `.zshenv` sets
/// `ZDOTDIR`, the later files come from there; that is carried in `_LUNETERM_SHARED_ZDOTDIR`,
/// which is not exported (a nested zsh finds it out again).
fn zsh_text(name: &str, dirs: &Dirs<'_>) -> Result<String, BadPath> {
    let real = quote_sh(dirs.home)?;
    Ok(format!(
        "\
_luneterm_real={real}
_luneterm_src=\"${{_LUNETERM_SHARED_ZDOTDIR:-$_luneterm_real}}/{name}\"
if [ -r \"$_luneterm_src\" ]; then
	_luneterm_home=$HOME
	if (( ${{+ZDOTDIR}} )); then _luneterm_zd=$ZDOTDIR; _luneterm_zx=${{(t)ZDOTDIR}}; fi
	HOME=$_luneterm_real
	unset ZDOTDIR
	[[ -n ${{_LUNETERM_SHARED_ZDOTDIR-}} ]] && ZDOTDIR=$_LUNETERM_SHARED_ZDOTDIR
	. \"$_luneterm_src\"
	[[ -n ${{ZDOTDIR-}} ]] && typeset -g _LUNETERM_SHARED_ZDOTDIR=$ZDOTDIR
	HOME=$_luneterm_home
	if (( ${{+_luneterm_zd}} )); then
		if [[ $_luneterm_zx == *export* ]]; then export ZDOTDIR=$_luneterm_zd
		else typeset +x ZDOTDIR; ZDOTDIR=$_luneterm_zd; fi
	else unset ZDOTDIR; fi
	unset _luneterm_home _luneterm_zd _luneterm_zx
	if [[ ${{HISTFILE-}} == \"$_luneterm_real\"/* && $HISTFILE != \"$HOME\"/* ]]; then HISTFILE=$HOME${{HISTFILE#\"$_luneterm_real\"}}; fi
fi
unset _luneterm_src _luneterm_real
"
    ))
}

/// `.profile`, POSIX sh. Under bash it loads the first readable of the real `.bash_profile`,
/// `.bash_login` and `.profile` (what a bash login shell reads); under any other shell the real
/// `.profile`.
fn profile_text(dirs: &Dirs<'_>) -> Result<String, BadPath> {
    let real = quote_sh(dirs.home)?;
    Ok(format!(
        "\
_luneterm_real={real}
_luneterm_src=
if [ -n \"${{BASH_VERSION-}}\" ]; then
	for _luneterm_f in \"$_luneterm_real/.bash_profile\" \"$_luneterm_real/.bash_login\" \"$_luneterm_real/.profile\"; do
		if [ -r \"$_luneterm_f\" ]; then _luneterm_src=$_luneterm_f; break; fi
	done
	unset _luneterm_f
elif [ -r \"$_luneterm_real/.profile\" ]; then
	_luneterm_src=$_luneterm_real/.profile
fi
if [ -n \"$_luneterm_src\" ]; then
	_luneterm_home=$HOME
	HOME=$_luneterm_real
	. \"$_luneterm_src\"
	HOME=$_luneterm_home
	unset _luneterm_home
	case ${{HISTFILE-}} in \"$HOME\"/*) ;; \"$_luneterm_real\"/*) HISTFILE=$HOME${{HISTFILE#\"$_luneterm_real\"}} ;; esac
fi
unset _luneterm_src _luneterm_real
"
    ))
}

/// `.bashrc`: the real `.bashrc`, the same way.
fn bashrc_text(dirs: &Dirs<'_>) -> Result<String, BadPath> {
    let real = quote_sh(dirs.home)?;
    Ok(format!(
        "\
_luneterm_real={real}
if [ -r \"$_luneterm_real/.bashrc\" ]; then
	_luneterm_home=$HOME
	HOME=$_luneterm_real
	. \"$_luneterm_real/.bashrc\"
	HOME=$_luneterm_home
	unset _luneterm_home
	case ${{HISTFILE-}} in \"$HOME\"/*) ;; \"$_luneterm_real\"/*) HISTFILE=$HOME${{HISTFILE#\"$_luneterm_real\"}} ;; esac
fi
unset _luneterm_real
"
    ))
}

/// fish: the real `config.fish` runs with the real `HOME`.
fn fish_text(dirs: &Dirs<'_>, os: Os) -> Result<String, BadPath> {
    let real = quote_fish(dirs.home)?;
    let file = join(dirs.config, os, &["fish", "config.fish"])?;
    let file = quote_fish(Path::new(&file))?;
    Ok(format!(
        "\
if test -r {file}
	set -l _luneterm_home $HOME
	set -gx HOME {real}
	source {file}
	set -gx HOME $_luneterm_home
end
"
    ))
}

/// PowerShell: the real profile is dot-sourced (so `$PSScriptRoot` is its own directory) with
/// `$env:HOME` and `$HOME` (on Windows also `$env:USERPROFILE`) at the real home, put back in a
/// `finally`.
fn pwsh_text(file: File, dirs: &Dirs<'_>, os: Os) -> Result<String, BadPath> {
    let real = quote_pwsh(dirs.home)?;
    let profile = if os == Os::Windows {
        let dir = if file == File::PwshLegacy {
            "WindowsPowerShell"
        } else {
            "PowerShell"
        };
        join(dirs.documents.ok_or(BadPath)?, os, &[dir, PWSH_PROFILE])?
    } else {
        join(dirs.config, os, &["powershell", PWSH_PROFILE])?
    };
    let profile = quote_pwsh(Path::new(&profile))?;
    let (save, set, put, drop) = if os == Os::Windows {
        (
            "\t$__lunetermProfile = $env:USERPROFILE\n",
            format!("\t$env:USERPROFILE = {real}\n"),
            "\t\t$env:USERPROFILE = $__lunetermProfile\n",
            "__lunetermHome, __lunetermProfile",
        )
    } else {
        ("", String::new(), "", "__lunetermHome")
    };
    Ok(format!(
        "\
if (Test-Path -LiteralPath {profile}) {{
	$__lunetermHome = $env:HOME
{save}	$env:HOME = {real}
{set}	try {{ Set-Variable -Name HOME -Value {real} -Force -Scope Global }} catch {{}}
	try {{ . {profile} }} finally {{
		$env:HOME = $__lunetermHome
{put}		try {{ Set-Variable -Name HOME -Value $__lunetermHome -Force -Scope Global }} catch {{}}
		Remove-Variable -Name {drop} -ErrorAction SilentlyContinue
	}}
}}
"
    ))
}

/// git: two includes, first in the file so the profile's own settings below win.
fn git_text(dirs: &Dirs<'_>, os: Os) -> Result<String, BadPath> {
    let user = join(dirs.home, os, &[".gitconfig"])?;
    let xdg = join(dirs.config, os, &["git", "config"])?;
    Ok(format!(
        "[include]\n\tpath = {}\n\tpath = {}\n",
        quote_git(Path::new(&user))?,
        quote_git(Path::new(&xdg))?
    ))
}

#[cfg(test)]
mod tests;
