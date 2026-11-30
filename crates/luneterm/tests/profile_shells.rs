//! Real shells and git against a fake real home and a fake profile home (plan "profiles", step 5).
//!
//! `cargo test -p luneterm --test profile_shells --locked -- --nocapture`
//!
//! The blocks are written by the app's own functions (`prepare`, `reconcile`) into a profile home
//! under a scratch directory; the "real home" is another scratch directory. **No file of the true
//! home is read, linked or copied**, and every child gets an explicit environment (`env_clear`,
//! then `HOME`, `PATH`, `TERM` and what the case names). A shell that is not installed prints
//! `not run: <shell>` and the case passes; `scripts/check-profile-shells.sh` runs this where they
//! are all installed and fails on any `not run` for zsh, bash, sh, fish or git. Printed: lines
//! the children print about their own variables, never an environment or a file.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use luneterm::profiles::blocks::targets;
use luneterm::profiles::home::{Outcome, RealPaths, prepare, reconcile};
use luneterm::profiles::{ProfileId, Share};
use luneterm::shell_integration;
use luneterm::spawn::Os;

/// A scratch directory tree: the fake real home, the app's config directory, the profile home.
struct World {
    root: PathBuf,
    real: RealPaths,
    cfg: PathBuf,
    profile: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl World {
    /// The real home has a space and a quote in its name, as a user's can.
    fn new(tag: &str, share: Share) -> World {
        let root =
            std::env::temp_dir().join(format!("luneterm-pshells-{}-{tag}", std::process::id()));
        assert!(!root.exists(), "{} already exists", root.display());
        fs::create_dir_all(&root).expect("scratch");
        let root = root.canonicalize().expect("canonical scratch");
        let home = root.join("real o'home");
        fs::create_dir_all(&home).expect("real home");
        let cfg = root.join("cfg");
        // On Windows the app reads the real Documents folder from the system; without one the
        // PowerShell item is unavailable there.
        let documents = cfg!(windows).then(|| home.join("Documents"));
        let real = RealPaths::detect(&cfg, Some(home), None, documents).expect("real paths");
        let id = ProfileId::parse("p7k2m").expect("id");
        let profile = prepare(&cfg, &id).expect("prepare");
        let world = World {
            root,
            real,
            cfg,
            profile,
        };
        world.reconcile(share);
        world
    }

    /// Writes (or takes out) the blocks as the app does, and fails on any skipped target.
    fn reconcile(&self, share: Share) {
        for (target, outcome) in reconcile(&self.profile, share, Some(&self.real), Os::HOST) {
            assert!(
                !matches!(outcome, Outcome::Skipped(_)),
                "{:?} was skipped: {outcome:?}",
                target.rel
            );
        }
    }

    /// A file of the fake real home.
    fn real_file(&self, rel: &str, text: &str) {
        let path = self.real.home.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("parent");
        fs::write(path, text).expect("real file");
    }

    fn real(&self) -> &Path {
        &self.real.home
    }
}

fn shells() -> Share {
    Share {
        shell: true,
        powershell: true,
        git: true,
        cloud: false,
    }
}

/// The first of `names` that is a file on the test's `PATH` or in the usual directories.
fn find(names: &[&str]) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(
        ["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"]
            .iter()
            .map(PathBuf::from),
    );
    names
        .iter()
        .flat_map(|n| dirs.iter().map(move |d| d.join(n)))
        .find(|p| p.is_file())
}

/// The shell, or a printed `not run`.
fn need(names: &[&str]) -> Option<PathBuf> {
    let found = find(names);
    if found.is_none() {
        println!("not run: {}", names[0]);
    }
    found
}

/// Runs `program args` with a clean environment and `HOME` at `home`; its stdout.
fn run(program: &Path, args: &[&str], home: &Path, extra: &[(&str, &OsStr)]) -> String {
    let mut cmd = Command::new(program);
    // The working directory is the home too: a child must not find the checkout's `.git` (in the
    // container the worktree's `.git` file points at a path that does not exist, and git fails).
    cmd.args(args)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "dumb")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("POWERSHELL_TELEMETRY_OPTOUT", "1")
        .env("POWERSHELL_UPDATECHECK", "Off")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("the shell runs");
    without_osc(&String::from_utf8_lossy(&out.stdout))
}

/// `text` without the OSC sequences (`ESC ] ... BEL` or `ESC ] ... ESC \`) Luneterm's integration
/// prints at a prompt, which would otherwise stick to the front of the next line.
fn without_osc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\u{1b}]") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let end = match (after.find('\u{7}'), after.find("\u{1b}\\")) {
            (Some(a), Some(b)) if a < b => a + 1,
            (_, Some(b)) => b + 2,
            (Some(a), None) => a + 1,
            (None, None) => after.len(),
        };
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn has(out: &str, line: &str, what: &str) {
    assert!(
        out.lines().any(|l| l == line),
        "{what}: no line {line:?} in the output:\n{out}"
    );
}

/// What the shared file does, in every shell with `$HOME`: prints the home it sees, sets a history
/// file under it (as oh-my-zsh and most rc files do) and exports a variable.
const SHARED: &str =
    "echo \"shared:$HOME\"\nHISTFILE=\"$HOME/.the_history\"\nexport FROM_SHARED=yes\n";

/// 4.3 and 4.5 and the rest for a POSIX-like shell: what the child printed after the block.
fn assert_posix(out: &str, w: &World, shell: &str) {
    has(
        out,
        &format!("shared:{}", w.real().display()),
        &format!("{shell}: the shared file's HOME"),
    );
    has(
        out,
        &format!("after:{}", w.profile.display()),
        &format!("{shell}: HOME afterwards"),
    );
    has(
        out,
        &format!("hist:{}/.the_history", w.profile.display()),
        &format!("{shell}: HISTFILE moved under the profile"),
    );
    has(
        out,
        "from:yes",
        &format!("{shell}: an export of the shared file stays"),
    );
    has(
        out,
        "leak:",
        &format!("{shell}: no _luneterm name is left defined"),
    );
}

const POSIX_PROBE: &str = "echo \"after:$HOME\"; echo \"hist:$HISTFILE\"; echo \"from:$FROM_SHARED\"; echo \"leak:$(set | grep -Ec '^_luneterm_(real|src|home|f)=' | sed 's/^0$//')\"";

// ------------------------------------------------------------------------------------- zsh

const ZSH_PROBE: &str = "echo \"after:$HOME\"; echo \"hist:$HISTFILE\"; echo \"from:$FROM_SHARED\"; echo \"leak:${(k)parameters[(I)_luneterm*]}\"; echo \"zd:${+ZDOTDIR}\"; echo \"exported:$(env | grep -c '^_LUNETERM_SHARED')\"";

#[test]
fn zsh_plain() {
    let Some(zsh) = need(&["zsh"]) else { return };
    let w = World::new("zsh-plain", shells());
    w.real_file(".zshrc", SHARED);
    let out = run(&zsh, &["-i", "-c", ZSH_PROBE], &w.profile, &[]);
    assert_posix(&out, &w, "zsh");
    has(&out, "zd:0", "zsh: ZDOTDIR stays unset");
    has(
        &out,
        "exported:0",
        "zsh: the carried ZDOTDIR is not exported",
    );
}

#[test]
fn zsh_with_luneterms_wrappers() {
    let Some(zsh) = need(&["zsh"]) else { return };
    let w = World::new("zsh-wrappers", shells());
    w.real_file(".zshrc", SHARED);
    let install = shell_integration::install(&w.cfg).expect("the scripts are installed");
    let wrappers = PathBuf::from(install.root()).join("zsh");
    let probe = format!(
        "{ZSH_PROBE}; echo \"zdotdir:$ZDOTDIR\"; echo \"zdexport:$(env | grep -c '^ZDOTDIR=')\""
    );
    let out = run(
        &zsh,
        &["-i", "-c", &probe],
        &w.profile,
        &[
            ("ZDOTDIR", wrappers.as_os_str()),
            ("LUNETERM_USER_ZDOTDIR", w.profile.as_os_str()),
        ],
    );
    assert_posix(&out, &w, "zsh with wrappers");
    // The wrappers end by pointing ZDOTDIR at the user's directory (here the profile's home) so
    // that `.zlogin` and child shells use the user's own files; the block must not disturb that:
    // the value is that directory and it is still exported.
    has(
        &out,
        &format!("zdotdir:{}", w.profile.display()),
        "zsh with wrappers: ZDOTDIR value",
    );
    has(
        &out,
        "zdexport:1",
        "zsh with wrappers: ZDOTDIR still exported",
    );
    has(
        &out,
        "exported:0",
        "zsh with wrappers: the carried ZDOTDIR is not exported",
    );
}

#[test]
fn zsh_when_the_real_zshenv_exports_zdotdir_the_later_files_come_from_there() {
    let Some(zsh) = need(&["zsh"]) else { return };
    let w = World::new("zsh-zdotdir", shells());
    w.real_file(".zshenv", "export ZDOTDIR=\"$HOME/zd\"\n");
    w.real_file(".zshrc", "echo wrong:the-home-zshrc\n");
    w.real_file("zd/.zshrc", SHARED);
    let out = run(&zsh, &["-i", "-c", ZSH_PROBE], &w.profile, &[]);
    assert_posix(&out, &w, "zsh (real ZDOTDIR)");
    assert!(
        !out.contains("wrong:"),
        "the file of the real home was read instead of ZDOTDIR's:\n{out}"
    );
    has(&out, "zd:0", "zsh (real ZDOTDIR): ZDOTDIR is unset again");
    has(&out, "exported:0", "zsh (real ZDOTDIR): not exported");
}

#[test]
fn zsh_nested() {
    let Some(zsh) = need(&["zsh"]) else { return };
    let w = World::new("zsh-nested", shells());
    w.real_file(".zshrc", SHARED);
    let zsh_text = zsh.display().to_string();
    let inner = format!("{zsh_text} -i -c 'echo inner:$HOME; echo innerhist:$HISTFILE'");
    let out = run(&zsh, &["-i", "-c", &inner], &w.profile, &[]);
    has(
        &out,
        &format!("inner:{}", w.profile.display()),
        "zsh nested: HOME in the inner shell",
    );
    has(
        &out,
        &format!("innerhist:{}/.the_history", w.profile.display()),
        "zsh nested: HISTFILE in the inner shell",
    );
    let shared = format!("shared:{}", w.real().display());
    assert_eq!(
        out.lines().filter(|l| *l == shared).count(),
        2,
        "the shared file runs once in each shell:\n{out}"
    );
}

#[test]
fn zsh_oh_my_zsh_style_histfile() {
    let Some(zsh) = need(&["zsh"]) else { return };
    let w = World::new("zsh-omz", shells());
    // The line most plugin managers carry: set only when unset, from `$HOME`.
    w.real_file(".zshrc", "export ZSH=\"$HOME/.oh-my-zsh\"\n: ${HISTFILE:=$HOME/.zsh_history}\nHISTFILE=\"$HOME/.zsh_history\"\necho \"shared:$HOME\"\n");
    let out = run(
        &zsh,
        &["-i", "-c", "echo \"hist:$HISTFILE\"; echo \"zsh:$ZSH\""],
        &w.profile,
        &[],
    );
    has(
        &out,
        &format!("hist:{}/.zsh_history", w.profile.display()),
        "zsh oh-my-zsh style: HISTFILE",
    );
    // What the rc file computed from the real HOME stays pointing at the real home (D2).
    has(
        &out,
        &format!("zsh:{}/.oh-my-zsh", w.real().display()),
        "zsh oh-my-zsh style: ZSH",
    );
}

// ------------------------------------------------------------------------------------ bash

#[test]
fn bash_login_interactive() {
    let Some(bash) = need(&["bash"]) else { return };
    let w = World::new("bash-login", shells());
    // A bash login shell reads the first of .bash_profile, .bash_login, .profile: the profile's
    // own is `.profile` (the block), which loads the real `.bash_profile` first.
    w.real_file(".bash_profile", SHARED);
    w.real_file(".profile", "echo wrong:profile\n");
    let out = run(&bash, &["-l", "-i", "-c", POSIX_PROBE], &w.profile, &[]);
    assert_posix(&out, &w, "bash -l -i");
    assert!(
        !out.contains("wrong:"),
        "the real .profile was read before .bash_profile:\n{out}"
    );
}

#[test]
fn bash_through_luneterms_rc_file() {
    let Some(bash) = need(&["bash"]) else { return };
    let w = World::new("bash-rcfile", shells());
    w.real_file(".bash_profile", "echo \"profile-shared:$HOME\"\n");
    w.real_file(".bashrc", SHARED);
    let install = shell_integration::install(&w.cfg).expect("the scripts are installed");
    let rc = PathBuf::from(install.root())
        .join("bash")
        .join("luneterm-rc.bash");
    let out = run(
        &bash,
        &[
            "--rcfile",
            &rc.display().to_string(),
            "-i",
            "-c",
            POSIX_PROBE,
        ],
        &w.profile,
        &[],
    );
    has(
        &out,
        &format!("profile-shared:{}", w.real().display()),
        "bash rcfile: the login file's HOME",
    );
    assert_posix(&out, &w, "bash --rcfile");
}

#[test]
fn bash_a_real_bashrc_that_returns_early_still_gets_home_back() {
    let Some(bash) = need(&["bash"]) else { return };
    let w = World::new("bash-return", shells());
    // The guard most distributions' .bashrc starts with, here triggered by a variable (a real
    // non-interactive shell would not read .bashrc at all).
    w.real_file(".bashrc", "echo \"shared:$HOME\"\nHISTFILE=\"$HOME/.the_history\"\n[ -n \"$LUNE_SKIP\" ] && return\nexport FROM_SHARED=late\n");
    let out = run(
        &bash,
        &["-i", "-c", POSIX_PROBE],
        &w.profile,
        &[("LUNE_SKIP", OsStr::new("1"))],
    );
    has(
        &out,
        &format!("shared:{}", w.real().display()),
        "bash early return: the shared file ran",
    );
    has(
        &out,
        &format!("after:{}", w.profile.display()),
        "bash early return: HOME afterwards",
    );
    has(
        &out,
        &format!("hist:{}/.the_history", w.profile.display()),
        "bash early return: HISTFILE moved",
    );
    has(
        &out,
        "from:",
        "bash early return: the line after the return did not run",
    );
    has(
        &out,
        "leak:",
        "bash early return: no _luneterm name is left",
    );
}

// --------------------------------------------------------------------------------------- sh

#[test]
fn sh_login() {
    for names in [&["sh"][..], &["dash"][..]] {
        let Some(sh) = need(names) else { continue };
        let w = World::new(&format!("sh-{}", names[0]), shells());
        w.real_file(".profile", SHARED);
        let out = run(&sh, &["-l", "-c", POSIX_PROBE], &w.profile, &[]);
        assert_posix(&out, &w, names[0]);
    }
}

// ------------------------------------------------------------------------------------- fish

#[test]
fn fish_config() {
    let Some(fish) = need(&["fish"]) else { return };
    let w = World::new("fish", shells());
    w.real_file(
        ".config/fish/config.fish",
        "echo \"shared:$HOME\"\nset -gx FROM_SHARED yes\n",
    );
    let out = run(
        &fish,
        &[
            "-c",
            "echo \"after:$HOME\"; echo \"from:$FROM_SHARED\"; echo \"exported:\"(env | grep -c '^HOME=')",
        ],
        &w.profile,
        &[],
    );
    has(
        &out,
        &format!("shared:{}", w.real().display()),
        "fish: the shared file's HOME (assumption A2)",
    );
    has(
        &out,
        &format!("after:{}", w.profile.display()),
        "fish: HOME afterwards (assumption A2)",
    );
    has(&out, "from:yes", "fish: an export of the shared file stays");
    has(&out, "exported:1", "fish: HOME is still exported");
}

// ------------------------------------------------------------------------------------ pwsh

#[test]
fn pwsh_profile() {
    let Some(pwsh) = need(&["pwsh"]) else { return };
    let w = World::new("pwsh", shells());
    w.real_file(
        ".config/powershell/Microsoft.PowerShell_profile.ps1",
        "Write-Output \"shared-env:$env:HOME\"\nWrite-Output \"shared-var:$HOME\"\nfunction FromShared { 'yes' }\n",
    );
    let out = run(
        &pwsh,
        &[
            "-NoLogo",
            "-NonInteractive",
            "-Command",
            "Write-Output \"after-env:$env:HOME\"; Write-Output \"after-var:$HOME\"; Write-Output \"from:$(FromShared)\"; Write-Output \"leak:$((Get-Variable __luneterm* -ErrorAction SilentlyContinue | Measure-Object).Count)\"",
        ],
        &w.profile,
        &[],
    );
    let real = w.real().display();
    let profile = w.profile.display();
    has(
        &out,
        &format!("shared-env:{real}"),
        "pwsh: $env:HOME in the real profile",
    );
    has(
        &out,
        &format!("shared-var:{real}"),
        "pwsh: $HOME in the real profile",
    );
    has(
        &out,
        &format!("after-env:{profile}"),
        "pwsh: $env:HOME afterwards",
    );
    has(
        &out,
        &format!("after-var:{profile}"),
        "pwsh: $HOME afterwards",
    );
    has(
        &out,
        "from:yes",
        "pwsh: a function the real profile defines is visible",
    );
    has(&out, "leak:0", "pwsh: no variable of the block is left");
}

// ------------------------------------------------------------------------------------- git

fn git_value(git: &Path, home: &Path, key: &str) -> String {
    let out = run(
        git,
        &["config", "--global", "--includes", "--get", key],
        home,
        &[("GIT_CONFIG_NOSYSTEM", OsStr::new("1"))],
    );
    out.trim().to_owned()
}

#[test]
fn git_shared_on_the_real_name_is_read_and_the_profiles_own_wins() {
    let Some(git) = need(&["git"]) else { return };
    let w = World::new("git", shells());
    w.real_file(
        ".gitconfig",
        "[user]\n\tname = Real Name\n\temail = real@example.com\n",
    );
    // The second include, the XDG file, adds what the first lacks.
    w.real_file(".config/git/config", "[core]\n\teditor = real-editor\n");
    assert_eq!(git_value(&git, &w.profile, "user.name"), "Real Name");
    assert_eq!(git_value(&git, &w.profile, "core.editor"), "real-editor");
    // The profile's own setting, below the block, wins (assumption A1: the include is first).
    let own = w.profile.join(".gitconfig");
    let text = fs::read_to_string(&own).expect("the block");
    fs::write(&own, format!("{text}[user]\n\tname = Profile Name\n")).expect("own setting");
    assert_eq!(git_value(&git, &w.profile, "user.name"), "Profile Name");
    assert_eq!(
        git_value(&git, &w.profile, "user.email"),
        "real@example.com"
    );
    // Reconciling again keeps the profile's own lines.
    w.reconcile(shells());
    assert_eq!(git_value(&git, &w.profile, "user.name"), "Profile Name");
}

#[test]
fn git_shared_off_reads_nothing_of_the_real_files() {
    let Some(git) = need(&["git"]) else { return };
    let w = World::new("git-off", Share::default());
    w.real_file(".gitconfig", "[user]\n\tname = Real Name\n");
    assert_eq!(git_value(&git, &w.profile, "user.name"), "");
    // On and off again.
    w.reconcile(shells());
    assert_eq!(git_value(&git, &w.profile, "user.name"), "Real Name");
    w.reconcile(Share::default());
    assert_eq!(git_value(&git, &w.profile, "user.name"), "");
}

#[test]
fn a_missing_include_target_is_silent() {
    // A1: the real files are not there at all; git still answers, with nothing, and no error.
    let Some(git) = need(&["git"]) else { return };
    let w = World::new("git-missing", shells());
    assert_eq!(git_value(&git, &w.profile, "user.name"), "");
}

// ----------------------------------------------------------------------------- a BOM first

/// The UTF-8 byte order mark.
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// The `own:` lines of `out`.
fn own_lines(out: &str) -> Vec<&str> {
    out.lines().filter(|l| l.starts_with("own:")).collect()
}

/// F12: a profile's own startup file that starts with a UTF-8 BOM runs, after sharing is turned
/// on, every line it ran before (and the block runs too); turned off, it is byte for byte what
/// it was. A shell reads the BOM as part of the first word, so its own first line fails before
/// and after alike; PowerShell and fish skip it, so both their lines run before and after.
#[test]
fn a_bom_first_file_runs_what_it_ran_before_sharing_was_turned_on() {
    // (shell, its arguments, the file in the profile's home and in the real home, one line that
    // prints `<word>`)
    type Case = (
        &'static [&'static str],
        &'static [&'static str],
        &'static str,
        fn(&str) -> String,
    );
    let echo: fn(&str) -> String = |w| format!("echo {w}\n");
    let pwsh: fn(&str) -> String = |w| format!("Write-Output '{w}'\n");
    let cases: [Case; 6] = [
        (&["zsh"], &["-i", "-c", "true"], ".zshrc", echo),
        (&["bash"], &["-i", "-c", "true"], ".bashrc", echo),
        (&["sh"], &["-l", "-c", "true"], ".profile", echo),
        (&["dash"], &["-l", "-c", "true"], ".profile", echo),
        (&["fish"], &["-c", "true"], ".config/fish/config.fish", echo),
        (
            &["pwsh"],
            &["-NoLogo", "-NonInteractive", "-Command", "$null"],
            ".config/powershell/Microsoft.PowerShell_profile.ps1",
            pwsh,
        ),
    ];
    for (names, args, rel, line) in cases {
        let Some(shell) = need(names) else { continue };
        let w = World::new(&format!("bom-{}", names[0]), Share::default());
        w.real_file(rel, &line("shared:ran"));
        let own: Vec<u8> = [
            BOM,
            line("own:first").as_bytes(),
            line("own:second").as_bytes(),
        ]
        .concat();
        let path = rel.split('/').fold(w.profile.clone(), |p, c| p.join(c));
        fs::create_dir_all(path.parent().expect("parent")).expect("parent");
        fs::write(&path, &own).expect("own file");
        let before = run(&shell, args, &w.profile, &[]);
        let ran_before = own_lines(&before);
        assert!(
            ran_before.contains(&"own:second"),
            "{}: the file's own second line did not run before: {before}",
            names[0]
        );
        w.reconcile(shells());
        let after = run(&shell, args, &w.profile, &[]);
        has(
            &after,
            "shared:ran",
            &format!("{}: the block ran", names[0]),
        );
        assert_eq!(
            own_lines(&after),
            ran_before,
            "{}: the file's own lines that ran before",
            names[0]
        );
        w.reconcile(Share::default());
        assert!(
            fs::read(&path).expect("read") == own,
            "{}: sharing off gives the file back",
            names[0]
        );
    }
}

#[test]
fn a_bom_first_gitconfig_keeps_its_own_settings_and_reads_the_shared_ones() {
    let Some(git) = need(&["git"]) else { return };
    let w = World::new("bom-git", Share::default());
    w.real_file(
        ".gitconfig",
        "[user]\n\tname = Real Name\n\temail = real@example.com\n",
    );
    let own = [BOM, b"[user]\n\tname = Own Name\n".as_slice()].concat();
    let path = w.profile.join(".gitconfig");
    fs::write(&path, &own).expect("own file");
    assert_eq!(git_value(&git, &w.profile, "user.name"), "Own Name");
    w.reconcile(shells());
    assert_eq!(git_value(&git, &w.profile, "user.name"), "Own Name");
    assert_eq!(
        git_value(&git, &w.profile, "user.email"),
        "real@example.com"
    );
    w.reconcile(Share::default());
    assert!(fs::read(&path).expect("read") == own, "git: given back");
}

// ---------------------------------------------------------------------------------- targets

#[test]
fn every_written_target_is_one_the_table_names() {
    // Nothing is written anywhere the table does not name (the home holds the targets and the
    // directories above them, and nothing else).
    let w = World::new("targets", shells());
    let mut allowed: Vec<PathBuf> = Vec::new();
    for item in [
        luneterm::profiles::blocks::Item::Shell,
        luneterm::profiles::blocks::Item::Powershell,
        luneterm::profiles::blocks::Item::Git,
    ] {
        for t in targets(item, Os::HOST) {
            let mut p = PathBuf::new();
            for c in t.rel {
                p.push(c);
                allowed.push(p.clone());
            }
        }
    }
    fn walk(dir: &Path, base: &Path, found: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).expect("dir").flatten() {
            found.push(e.path().strip_prefix(base).expect("under").to_path_buf());
            if e.file_type().expect("type").is_dir() {
                walk(&e.path(), base, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(&w.profile, &w.profile, &mut found);
    for f in found {
        assert!(
            allowed.contains(&f),
            "{} is not a target of the table",
            f.display()
        );
    }
}
