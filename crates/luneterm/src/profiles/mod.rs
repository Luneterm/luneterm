//! Profiles (plan "profiles", D6 to D8, D21): a profile is a separate home folder a tab can run in,
//! with its own dotfiles, history and git identity.
//!
//! This module is the pure model: [`ProfileId`], [`ProfileColor`], [`Share`], [`Profile`] and the
//! list, [`Profiles`]. The file is [`crate::persist::profiles_file`]; nothing here touches the disk.
//!
//! **Boundary: values read from JSON become path components.** An id is read from `profiles.json`
//! and from `workspace.json` and is later joined into a path, so the only ways to make one are
//! [`ProfileId::parse`] (exactly ASCII `[a-z0-9]{5,16}`, not `default`) and
//! [`ProfileId::generate`], and the only code that joins one into a path is [`profile_dir`] and
//! [`home_dir`].

pub mod blocks;
pub mod create;
pub mod delete;
pub mod home;
#[cfg(target_os = "macos")]
pub mod keychain;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::persist::Json;
use crate::spawn::Os;
use crate::title::is_bidi_control;

/// The characters of a generated id: no `i`, `l`, `o`, `u`, `0`, `1` (easy to misread).
const ALPHABET: &[u8; 30] = b"abcdefghjkmnpqrstvwxyz23456789";
/// How many of [`ALPHABET`] are letters (they come first): the first character of an id is one.
const LETTERS: usize = 22;
/// Characters of a generated id. The floor of 5 keeps every Windows device name (`con`, `nul`,
/// `com1`, ...: 3 or 4 characters) out.
const GENERATED_LEN: usize = 5;
/// The shortest and longest id read back.
const MIN_ID_LEN: usize = 5;
const MAX_ID_LEN: usize = 16;
/// How many ids [`ProfileId::generate`] tries before it gives up.
const GENERATE_TRIES: usize = 64;
/// Draws of one random byte [`pick`] makes before it gives up (a source that never gives one
/// below the bound).
const PICK_TRIES: usize = 64;

/// The most profiles there are.
pub const MAX_PROFILES: usize = 32;
/// The longest name, in characters.
pub const MAX_NAME_CHARS: usize = 32;

/// The id of a profile: ASCII `[a-z0-9]{5,16}`, never `default`. It is the name of a folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileId(String);

impl ProfileId {
    /// `text` as an id, or `None` unless it is exactly ASCII `[a-z0-9]{5,16}` and not `default`.
    pub fn parse(text: &str) -> Option<ProfileId> {
        let ok = (MIN_ID_LEN..=MAX_ID_LEN).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && text != "default";
        ok.then(|| ProfileId(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A new id: 5 characters, the first a letter, from random bytes `random` fills. An id for
    /// which `taken` is true is not used (the caller checks the list **and** that the folder
    /// `<config>/profiles/<id>` does not exist); after 64 tries, or when the random source fails,
    /// an error.
    pub fn generate(
        random: &mut dyn FnMut(&mut [u8]) -> io::Result<()>,
        taken: &dyn Fn(&ProfileId) -> bool,
    ) -> io::Result<ProfileId> {
        for _ in 0..GENERATE_TRIES {
            let mut id = String::with_capacity(GENERATED_LEN);
            id.push(char::from(ALPHABET[pick(random, LETTERS)?]));
            for _ in 1..GENERATED_LEN {
                id.push(char::from(ALPHABET[pick(random, ALPHABET.len())?]));
            }
            let id = ProfileId(id);
            if !taken(&id) {
                return Ok(id);
            }
        }
        Err(io::Error::other("no free profile id"))
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A uniform number below `n` (`1..=255`) from single random bytes, by rejection: no modulo bias.
fn pick(random: &mut dyn FnMut(&mut [u8]) -> io::Result<()>, n: usize) -> io::Result<usize> {
    let limit = 256 - 256 % n;
    for _ in 0..PICK_TRIES {
        let mut byte = [0u8; 1];
        random(&mut byte)?;
        if usize::from(byte[0]) < limit {
            return Ok(usize::from(byte[0]) % n);
        }
    }
    Err(io::Error::other("the random source gave no usable byte"))
}

/// `<config_dir>/profiles/<id>`: the profile's folder. With [`home_dir`], the only code that joins
/// an id into a path. `config_dir` is as the caller has it (the app passes an absolute one).
pub fn profile_dir(config_dir: &Path, id: &ProfileId) -> PathBuf {
    config_dir.join("profiles").join(id.as_str())
}

/// `<config_dir>/profiles/<id>/home`: what `HOME` is in a tab of the profile.
pub fn home_dir(config_dir: &Path, id: &ProfileId) -> PathBuf {
    profile_dir(config_dir, id).join("home")
}

/// The seven colours of a profile's mark (D21), saved by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileColor {
    Blue,
    Teal,
    Green,
    Yellow,
    Orange,
    Pink,
    Purple,
}

impl ProfileColor {
    /// Every colour, in the order they are offered.
    pub const ALL: [ProfileColor; 7] = [
        ProfileColor::Blue,
        ProfileColor::Teal,
        ProfileColor::Green,
        ProfileColor::Yellow,
        ProfileColor::Orange,
        ProfileColor::Pink,
        ProfileColor::Purple,
    ];

    /// The name the colour is saved under.
    pub fn name(self) -> &'static str {
        match self {
            ProfileColor::Blue => "blue",
            ProfileColor::Teal => "teal",
            ProfileColor::Green => "green",
            ProfileColor::Yellow => "yellow",
            ProfileColor::Orange => "orange",
            ProfileColor::Pink => "pink",
            ProfileColor::Purple => "purple",
        }
    }

    /// The colour saved under `name`; `None` for any other text.
    pub fn from_name(name: &str) -> Option<ProfileColor> {
        ProfileColor::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The colour's red, green and blue.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            ProfileColor::Blue => [0x7a, 0xa2, 0xf7],
            ProfileColor::Teal => [0x4f, 0xb8, 0xb0],
            ProfileColor::Green => [0x8f, 0xc4, 0x6b],
            ProfileColor::Yellow => [0xe2, 0xb9, 0x3d],
            ProfileColor::Orange => [0xe0, 0x97, 0x5a],
            ProfileColor::Pink => [0xe5, 0x7b, 0x8b],
            ProfileColor::Purple => [0xb4, 0x8a, 0xe8],
        }
    }
}

/// What a profile loads from the real home (D22): the same four flags on every system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Share {
    /// The shell startup files (macOS and Linux).
    pub shell: bool,
    /// The PowerShell profile.
    pub powershell: bool,
    /// `.gitconfig`.
    pub git: bool,
    /// AWS, gcloud and kubectl configuration.
    pub cloud: bool,
}

impl Share {
    /// What a new profile shares: the shell files and the PowerShell profile, not git or cloud.
    pub fn recommended() -> Share {
        Share {
            shell: true,
            powershell: true,
            git: false,
            cloud: false,
        }
    }
}

/// A sharing row the Profiles page and the New Profile dialog show (D22): which of the four flags it
/// flips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareRow {
    Shell,
    Powershell,
    Git,
    Cloud,
}

impl ShareRow {
    /// The rows shown on `os`, in order: the shell startup files are macOS and Linux only (D22).
    pub fn shown(os: Os) -> &'static [ShareRow] {
        match os {
            Os::Windows => &[ShareRow::Powershell, ShareRow::Git, ShareRow::Cloud],
            Os::Macos | Os::Linux => &[
                ShareRow::Shell,
                ShareRow::Powershell,
                ShareRow::Git,
                ShareRow::Cloud,
            ],
        }
    }
}

impl Share {
    /// Whether `row`'s flag is on.
    pub fn get(self, row: ShareRow) -> bool {
        match row {
            ShareRow::Shell => self.shell,
            ShareRow::Powershell => self.powershell,
            ShareRow::Git => self.git,
            ShareRow::Cloud => self.cloud,
        }
    }

    /// `row`'s flag set to `on`.
    pub fn set(&mut self, row: ShareRow, on: bool) {
        match row {
            ShareRow::Shell => self.shell = on,
            ShareRow::Powershell => self.powershell = on,
            ShareRow::Git => self.git = on,
            ShareRow::Cloud => self.cloud = on,
        }
    }
}

/// The ink of a profile's mark letter (D21).
pub const MARK_INK: [u8; 3] = [0x0c, 0x0c, 0x0d];

/// The letter of a profile's mark: the name's first letter or digit in upper case (D21); `None`
/// when the name has neither.
pub fn mark_letter(name: &str) -> Option<char> {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .and_then(|c| c.to_uppercase().next())
}

/// One profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub id: ProfileId,
    pub name: String,
    pub color: ProfileColor,
    pub share: Share,
    /// Members of the profile's object this build does not know, in file order, written back.
    pub unknown: Vec<(String, Json)>,
    /// The same for the `share` object.
    pub share_unknown: Vec<(String, Json)>,
}

/// Why a name is refused (D21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// Empty after trimming.
    Empty,
    /// Over [`MAX_NAME_CHARS`] characters.
    TooLong,
    /// Holds a control or bidi control character, or a line or paragraph separator (what the
    /// group editor refuses).
    Control,
    /// "Default", whatever its case: that is the real home.
    Reserved,
    /// Another profile has it (whatever the case).
    Taken,
}

/// Why a profile is not created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateError {
    Name(NameError),
    /// There are [`MAX_PROFILES`] already.
    TooMany,
    /// A profile has this id already.
    DuplicateId,
}

/// A place a tab can be opened in: the real home or a profile. Position 1 is Default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Default,
    Profile(ProfileId),
}

/// The profiles, in the order the user sees them, and the one new tabs open in.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profiles {
    pub list: Vec<Profile>,
    /// "Use for new tabs": a listed profile, else Default.
    pub new_tab: Option<ProfileId>,
    /// Profiles being deleted (step 10): from the confirm until the delete is done or refused.
    /// In memory only; plain new tabs, the position keys and spawns skip them.
    pub deleting: Vec<ProfileId>,
}

/// `name` trimmed, when it passes the rules that need no list (D21).
pub fn basic_name(name: &str) -> Result<String, NameError> {
    let name = name.trim();
    if name.is_empty() {
        Err(NameError::Empty)
    } else if name.chars().count() > MAX_NAME_CHARS {
        Err(NameError::TooLong)
    } else if name
        .chars()
        .any(|c| c.is_control() || is_bidi_control(c) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        Err(NameError::Control)
    } else if name.to_lowercase() == "default" {
        Err(NameError::Reserved)
    } else {
        Ok(name.to_owned())
    }
}

impl Profiles {
    pub fn get(&self, id: &ProfileId) -> Option<&Profile> {
        self.list.iter().find(|p| &p.id == id)
    }

    fn get_mut(&mut self, id: &ProfileId) -> Option<&mut Profile> {
        self.list.iter_mut().find(|p| &p.id == id)
    }

    /// `name` as a profile's name: trimmed, 1 to 32 characters, no control character, not
    /// "Default", and not any other profile's (whatever the case). `except` is the profile being
    /// renamed, whose own name does not count.
    pub fn valid_name(&self, name: &str, except: Option<&ProfileId>) -> Result<String, NameError> {
        let name = basic_name(name)?;
        let lower = name.to_lowercase();
        let taken = self
            .list
            .iter()
            .filter(|p| Some(&p.id) != except)
            .any(|p| p.name.to_lowercase() == lower);
        if taken {
            Err(NameError::Taken)
        } else {
            Ok(name)
        }
    }

    /// Adds a profile at the end of the list. Nothing changes on an error.
    pub fn create(
        &mut self,
        id: ProfileId,
        name: &str,
        color: ProfileColor,
        share: Share,
    ) -> Result<(), CreateError> {
        if self.list.len() >= MAX_PROFILES {
            return Err(CreateError::TooMany);
        }
        if self.get(&id).is_some() {
            return Err(CreateError::DuplicateId);
        }
        let name = self.valid_name(name, None).map_err(CreateError::Name)?;
        self.list.push(Profile {
            id,
            name,
            color,
            share,
            unknown: Vec::new(),
            share_unknown: Vec::new(),
        });
        Ok(())
    }

    /// Renames a profile; `Ok(false)` when there is no such profile.
    pub fn rename(&mut self, id: &ProfileId, name: &str) -> Result<bool, NameError> {
        let name = self.valid_name(name, Some(id))?;
        Ok(self.get_mut(id).map(|p| p.name = name).is_some())
    }

    /// `false` when there is no such profile.
    pub fn recolour(&mut self, id: &ProfileId, color: ProfileColor) -> bool {
        self.get_mut(id).map(|p| p.color = color).is_some()
    }

    /// `false` when there is no such profile.
    pub fn set_share(&mut self, id: &ProfileId, share: Share) -> bool {
        self.get_mut(id).map(|p| p.share = share).is_some()
    }

    /// Takes the profile out of the list, and as the new-tab profile when it was that.
    pub fn remove(&mut self, id: &ProfileId) -> Option<Profile> {
        let at = self.list.iter().position(|p| &p.id == id)?;
        if self.new_tab.as_ref() == Some(id) {
            self.new_tab = None;
        }
        Some(self.list.remove(at))
    }

    /// Marks a listed profile as being deleted; `false` when it is not listed or marked already.
    pub fn mark_deleting(&mut self, id: &ProfileId) -> bool {
        if self.get(id).is_none() || self.is_deleting(id) {
            return false;
        }
        self.deleting.push(id.clone());
        true
    }

    /// The delete is done or was refused: the mark goes (the profile stays listed if it is).
    pub fn clear_deleting(&mut self, id: &ProfileId) {
        self.deleting.retain(|d| d != id);
    }

    pub fn is_deleting(&self, id: &ProfileId) -> bool {
        self.deleting.contains(id)
    }

    /// A listed profile a tab may start in: not one being deleted.
    pub fn usable(&self, id: &ProfileId) -> Option<&Profile> {
        self.get(id).filter(|_| !self.is_deleting(id))
    }

    /// Chooses the profile new tabs open in (`None`: Default). `false`, and nothing changes, when
    /// `id` names no listed profile.
    pub fn set_new_tab(&mut self, id: Option<&ProfileId>) -> bool {
        match id {
            None => {
                self.new_tab = None;
                true
            }
            Some(id) if self.get(id).is_some() => {
                self.new_tab = Some(id.clone());
                true
            }
            Some(_) => false,
        }
    }

    /// The profile a plain new tab opens in (D15, 8.1): the one marked "Use for new tabs" while it
    /// is still listed, else `None` (Default).
    pub fn new_tab_profile(&self) -> Option<ProfileId> {
        self.new_tab
            .as_ref()
            .filter(|id| self.usable(id).is_some())
            .cloned()
    }

    /// Where a profile is in the pickers and for the position keys: Default is 1, the list
    /// follows.
    pub fn position(&self, id: &ProfileId) -> Option<usize> {
        self.list.iter().position(|p| &p.id == id).map(|i| i + 2)
    }

    /// The place at position `n` (1 is Default); `None` past the end, for 0, and for a profile
    /// being deleted (the positions of the others do not move while it is).
    pub fn at_position(&self, n: usize) -> Option<Choice> {
        match n {
            0 => None,
            1 => Some(Choice::Default),
            n => self
                .list
                .get(n - 2)
                .filter(|p| !self.is_deleting(&p.id))
                .map(|p| Choice::Profile(p.id.clone())),
        }
    }
}

#[cfg(test)]
mod tests;
