//! Creating a profile (plan "profiles", step 9, D18, D20): what the New Profile dialog edits
//! ([`Draft`]) and the one function its button runs ([`create`]), over the model and a config
//! directory so a test drives it with a scratch one.
//!
//! The order of [`create`] is fixed: validate the name, add the profile, make its home
//! ([`home::prepare`]), copy settings files (the "copy" start) with every sharing flag off or set
//! the chosen ones, bring the dotfiles in line ([`home::reconcile`]), save `profiles.json`. If the
//! home cannot be made the profile is taken out of the list again and nothing is saved.
//!
//! The id the dialog shows in its footer is made when the dialog opens ([`reserve_id`]) and lives
//! in memory only: Cancel leaves no directory and no list entry.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::blocks::Target;
use super::home::{self, Outcome, RealPaths};
use super::{
    Choice, CreateError, NameError, ProfileColor, ProfileId, Profiles, Share, home_dir, profile_dir,
};
use crate::spawn::Os;

/// How the new home starts (the dialog's three choices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Load some files from the real home (the chosen sharing rows).
    Share,
    /// A bare home.
    Empty,
    /// A one-time copy of another profile's settings files; nothing is shared.
    Copy,
}

/// Why a profile was not created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateFailure {
    Name(NameError),
    /// There are [`super::MAX_PROFILES`] already.
    TooMany,
    /// The id is in use (a draw that came out twice; the dialog's id is checked against the list).
    DuplicateId,
    /// The home folder could not be made or checked. No path.
    Home,
}

/// What the New Profile dialog edits.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// The id the profile will have, reserved in memory when the dialog opened.
    pub id: ProfileId,
    pub name: String,
    pub color: ProfileColor,
    pub start: Start,
    /// The sharing rows under [`Start::Share`].
    pub share: Share,
    /// What [`Start::Copy`] copies from.
    pub copy_from: Choice,
    /// The "Copy from" list is open.
    pub copy_open: bool,
    /// What the last attempt to create it came to, shown in the dialog.
    pub failure: Option<CreateFailure>,
}

impl Draft {
    /// A fresh dialog: no name yet, the first colour no profile has, "share some files" with the
    /// recommended rows, copying from the first source there is.
    pub fn new(id: ProfileId, profiles: &Profiles, sources: &[Choice]) -> Draft {
        let color = ProfileColor::ALL
            .into_iter()
            .find(|c| profiles.list.iter().all(|p| p.color != *c))
            .unwrap_or(ProfileColor::ALL[profiles.list.len() % ProfileColor::ALL.len()]);
        Draft {
            id,
            name: String::new(),
            color,
            start: Start::Share,
            share: Share::recommended(),
            copy_from: sources.first().cloned().unwrap_or(Choice::Default),
            copy_open: false,
            failure: None,
        }
    }

    /// The share flags the new profile gets: the chosen rows under [`Start::Share`], else none.
    pub fn effective_share(&self) -> Share {
        match self.start {
            Start::Share => self.share,
            Start::Empty | Start::Copy => Share::default(),
        }
    }
}

/// What "Copy from" offers: Default when the real home is known (D23), then each profile.
pub fn copy_sources(profiles: &Profiles, real: Option<&RealPaths>) -> Vec<Choice> {
    real.map(|_| Choice::Default)
        .into_iter()
        .chain(profiles.list.iter().map(|p| Choice::Profile(p.id.clone())))
        .collect()
}

/// A new id for the dialog: none a listed profile has and none whose folder exists. The only
/// randomness is the OS's; an error when it gives none.
pub fn reserve_id(config_dir: &Path, profiles: &Profiles) -> io::Result<ProfileId> {
    let taken = |id: &ProfileId| {
        profiles.get(id).is_some() || fs::symlink_metadata(profile_dir(config_dir, id)).is_ok()
    };
    ProfileId::generate(&mut |bytes| crate::ctl::token::random(bytes), &taken)
}

/// What the app gives [`create`] besides the list.
#[derive(Debug, Clone, Copy)]
pub struct Env<'a> {
    pub config_dir: &'a Path,
    pub real: Option<&'a RealPaths>,
    pub os: Os,
}

/// What [`create`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Created {
    pub id: ProfileId,
    /// What `reconcile` did to each target (kept for the Profiles page).
    pub outcomes: Vec<(Target, Outcome)>,
    /// What the copy did to each settings file (`Start::Copy` only).
    pub copied: Vec<(PathBuf, Outcome)>,
}

/// The dialog's button (9.3), in this order: validate the name; add the profile; `prepare`; for a
/// copy, `copy_settings_files` (all sharing off); `reconcile`; `save` the list. A home that
/// cannot be made takes the profile out again and saves nothing. The caller opens the tab.
pub fn create(
    profiles: &mut Profiles,
    draft: &Draft,
    env: &Env<'_>,
    save: &mut dyn FnMut(&Profiles),
) -> Result<Created, CreateFailure> {
    let name = profiles
        .valid_name(&draft.name, None)
        .map_err(CreateFailure::Name)?;
    let share = draft.effective_share();
    profiles
        .create(draft.id.clone(), &name, draft.color, share)
        .map_err(|e| match e {
            CreateError::Name(n) => CreateFailure::Name(n),
            CreateError::TooMany => CreateFailure::TooMany,
            CreateError::DuplicateId => CreateFailure::DuplicateId,
        })?;
    let Ok(home) = home::prepare(env.config_dir, &draft.id) else {
        // Nothing is saved; the folders `prepare` may have made are not touched (nothing here
        // deletes a directory).
        profiles.remove(&draft.id);
        return Err(CreateFailure::Home);
    };
    let copied = match draft.start {
        Start::Copy => match copy_source(profiles, &draft.copy_from, env) {
            Some(from) => home::copy_settings_files(from.as_copy_from(), &home, env.os),
            None => Vec::new(),
        },
        Start::Share | Start::Empty => Vec::new(),
    };
    let outcomes = home::reconcile(&home, share, env.real, env.os);
    save(profiles);
    Ok(Created {
        id: draft.id.clone(),
        outcomes,
        copied,
    })
}

/// What a copy reads: the real home (its files where the sharing blocks read them), or a listed
/// profile's home. `None` for Default without known real paths and for a profile that is not
/// listed: nothing is copied.
fn copy_source<'a>(profiles: &Profiles, from: &Choice, env: &Env<'a>) -> Option<CopySource<'a>> {
    match from {
        Choice::Default => env.real.map(CopySource::Real),
        Choice::Profile(id) => profiles
            .get(id)
            .map(|_| CopySource::Profile(home_dir(env.config_dir, id))),
    }
}

/// [`home::CopyFrom`] with the profile home's path owned.
enum CopySource<'a> {
    Real(&'a RealPaths),
    Profile(PathBuf),
}

impl CopySource<'_> {
    fn as_copy_from(&self) -> home::CopyFrom<'_> {
        match self {
            CopySource::Real(real) => home::CopyFrom::Real(real),
            CopySource::Profile(home) => home::CopyFrom::Profile(home),
        }
    }
}

/// `path` as the dialog shows it: the real home as `~`.
pub fn tilde(path: &Path, real_home: Option<&Path>) -> String {
    if let Some(home) = real_home
        && let Ok(rest) = path.strip_prefix(home)
    {
        if rest.as_os_str().is_empty() {
            return "~".to_owned();
        }
        return format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests;
