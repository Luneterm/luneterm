//! A profile tab's PowerShell on Windows, through the functions the app calls (plan "profiles",
//! step 7): a real `powershell.exe` (and, when `LUNETERM_TEST_PWSH7` names one, a `pwsh.exe`) in a
//! ConPTY, started with the profile environment and the loader of `-NoProfile -NoExit -Command`.
//!
//! `cargo test -p luneterm --test profile_windows --locked -- --nocapture`
//!
//! Everything lives in scratch directories under the temp directory: the profile, its config
//! directory and the fake "real" home. **Nothing is copied from the true home.** The child answers
//! by writing a file in the scratch directory, so no screen text is parsed; the typed line prints
//! nothing about the environment. Elsewhere the test prints `skipped` and passes.

#[cfg(not(windows))]
#[test]
fn windows_only() {
    println!("skipped: a profile tab's PowerShell is started on Windows only");
}

#[cfg(windows)]
mod windows {
    use std::fs;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use lune_pty::PtySize;
    use luneterm::profiles::home::RealPaths;
    use luneterm::profiles::{Profile, ProfileColor, ProfileId, Share, home_dir};
    use luneterm::settings::Settings;
    use luneterm::shell_integration::pwsh_literal;
    use luneterm::spawn::{self, ProfileStart};

    const SIZE: PtySize = PtySize {
        columns: 220,
        rows: 30,
        pixel_width: 0,
        pixel_height: 0,
    };
    const PROMPT_WAIT: Duration = Duration::from_secs(90);
    const ANSWER_WAIT: Duration = Duration::from_secs(60);

    /// A directory this run makes (it must not exist before).
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            // The time too: a process id is reused, and a failed run can leave a directory.
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir()
                .join(format!("luneterm-pw-{}-{nanos}-{tag}", std::process::id()));
            assert!(!dir.exists(), "{} already exists", dir.display());
            fs::create_dir_all(&dir).expect("scratch");
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // A child that was just killed can still hold its directory for a moment.
            for _ in 0..50 {
                if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn profile(share: Share) -> Profile {
        Profile {
            id: ProfileId::parse("p7k2m").expect("an id"),
            name: "Work".to_owned(),
            color: ProfileColor::Blue,
            share,
            unknown: Vec::new(),
            share_unknown: Vec::new(),
        }
    }

    /// Kills the child and waits (a few seconds at most) until it has gone.
    fn stop(pty: &mut dyn lune_pty::Pty) {
        let _ = pty.kill();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if pty.try_exit_code().is_ok_and(|c| c.is_some()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// `bytes` as text without the escape sequences (CSI, OSC and two-byte ones).
    fn plain(bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\u{1b}' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The folder of a PowerShell's profile under `Documents`.
    fn folder(program: &str) -> &'static str {
        if program.to_ascii_lowercase().contains("pwsh") {
            "PowerShell"
        } else {
            "WindowsPowerShell"
        }
    }

    /// What one run answered, split on `|`.
    struct Answer {
        home_var: String,
        profile_var: String,
        function: String,
        variable: String,
        history: String,
        userprofile: String,
        real_ran: String,
        /// The typed line reached the history file under the profile home.
        history_saved: bool,
        /// What the terminal showed up to the answer, escape sequences taken out.
        screen: String,
    }

    /// Starts `program` as a tab of `profile` in `config_dir` (nothing asked for as directory),
    /// types one line that writes the answer to a file, and returns it. `sharing_policy`: the
    /// execution policy the child gets (the machine's own `Restricted` forbids running any
    /// profile file, so a shared PowerShell profile needs one that allows local scripts).
    fn run(
        program: &str,
        config_dir: &Path,
        profile: &Profile,
        real: Option<&RealPaths>,
        integration: bool,
        sharing_policy: bool,
        out: &Path,
    ) -> Result<Answer, String> {
        let settings = Settings {
            shell: program.to_owned(),
            shell_integration: integration,
            ..Settings::default()
        };
        let mut tab = spawn::tab_env("C:\\opt\\luneterm.exe", "PwInstance_0123456789", 7);
        if sharing_policy {
            tab.push((
                "PSExecutionPolicyPreference".to_owned(),
                "RemoteSigned".to_owned(),
            ));
        }
        tab.push(("POWERSHELL_TELEMETRY_OPTOUT".to_owned(), "1".to_owned()));
        tab.push(("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned()));
        let start = ProfileStart {
            profile,
            real,
            reconcile: true,
        };
        let (launched, outcomes) = spawn::launch_in_profile(
            &lune_pty::PortablePtyBackend::new(),
            &settings,
            SIZE,
            None,
            config_dir,
            &tab,
            &start,
        );
        outcomes.ok_or("the profile was not reconciled")?;
        let (mut pty, _) = launched.map_err(|f| format!("spawn: {:?} ({})", f.kind, f.program))?;
        let mut reader = pty
            .take_reader()
            .map_err(|e| format!("reader: {:?}", e.kind()))?;
        let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
        let sink = Arc::clone(&seen);
        // ConPTY asks where the cursor is (`ESC [ 6 n`) before it starts the child, and waits for
        // the answer, as a terminal gives it: the app's engine does; here the reader does.
        let answer_to = pty.writer();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                for _ in buf[..n].windows(4).filter(|w| w == b"\x1b[6n") {
                    let _ = answer_to.write_all(b"\x1b[1;1R");
                }
                sink.lock().expect("lock").extend_from_slice(&buf[..n]);
            }
        });
        let tail = |seen: &Arc<Mutex<Vec<u8>>>| {
            let bytes = seen.lock().expect("lock");
            let from = bytes.len().saturating_sub(300);
            String::from_utf8_lossy(&bytes[from..]).into_owned()
        };
        // The first prompt shows the directory, which is the profile's home.
        let home = home_dir(config_dir, &profile.id);
        let want = format!("{}> ", home.display());
        let started = Instant::now();
        loop {
            let text = plain(&seen.lock().expect("lock"));
            if text.contains(&want) {
                break;
            }
            if started.elapsed() > PROMPT_WAIT {
                stop(&mut *pty);
                return Err(format!(
                    "no prompt in {PROMPT_WAIT:?}; tail: {:?}",
                    tail(&seen)
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let out_literal = pwsh_literal(&out.display().to_string());
        let line = format!(
            "[IO.File]::WriteAllText({out_literal}, \"$HOME|$PROFILE|$(try {{ LtFn }} catch {{ 'MISSING' }})|$(if (Test-Path variable:LtVar) {{ $LtVar }} else {{ 'MISSING' }})|$((Get-PSReadLineOption).HistorySavePath)|$env:USERPROFILE|$(if (Test-Path variable:LtReal) {{ $LtReal }} else {{ 'MISSING' }})|END\")\r"
        );
        pty.write_all(line.as_bytes())
            .map_err(|e| format!("write: {:?}", e.kind()))?;
        let started = Instant::now();
        // `WriteAllText` creates the file before it writes: the answer is whole only once its
        // last field, `END`, is there.
        let answer = loop {
            if let Ok(text) = fs::read_to_string(out)
                && let Some(whole) = text.strip_suffix("|END")
            {
                break whole.to_owned();
            }
            if started.elapsed() > ANSWER_WAIT {
                stop(&mut *pty);
                return Err(format!(
                    "no answer in {ANSWER_WAIT:?}; tail: {:?}",
                    tail(&seen)
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        // PSReadLine saves a line as it is accepted: it is in the profile's history file.
        let history_file = home
            .join("AppData")
            .join("Roaming")
            .join("Microsoft")
            .join("Windows")
            .join("PowerShell")
            .join("PSReadLine")
            .join("ConsoleHost_history.txt");
        let started = Instant::now();
        let history_saved = loop {
            if fs::read_to_string(&history_file).is_ok_and(|t| t.contains("WriteAllText")) {
                break true;
            }
            if started.elapsed() > Duration::from_secs(15) {
                break false;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        stop(&mut *pty);
        let screen = plain(&seen.lock().expect("lock"));
        let parts: Vec<&str> = answer.split('|').collect();
        if parts.len() != 7 {
            return Err(format!("the answer has {} fields", parts.len()));
        }
        Ok(Answer {
            home_var: parts[0].to_owned(),
            profile_var: parts[1].to_owned(),
            function: parts[2].to_owned(),
            variable: parts[3].to_owned(),
            history: parts[4].to_owned(),
            userprofile: parts[5].to_owned(),
            real_ran: parts[6].to_owned(),
            history_saved,
            screen,
        })
    }

    /// The profile home's own PowerShell profile, with unscoped definitions.
    fn write_profile_of_the_profile(config_dir: &Path, program: &str, id: &ProfileId) {
        let dir = home_dir(config_dir, id)
            .join("Documents")
            .join(folder(program));
        fs::create_dir_all(&dir).expect("profile folder");
        fs::write(
            dir.join("Microsoft.PowerShell_profile.ps1"),
            "function LtFn { 'fn-from-profile' }\r\n$LtVar = 'var-from-profile'\r\n",
        )
        .expect("write profile");
    }

    fn check(program: &str, config_dir: &Path, profile: &Profile, got: &Answer) {
        let home = home_dir(config_dir, &profile.id);
        let home = home.display().to_string();
        assert_eq!(got.home_var, home, "$HOME");
        assert_eq!(got.userprofile, home, "$env:USERPROFILE");
        assert_eq!(
            got.profile_var,
            format!(
                "{home}\\Documents\\{}\\Microsoft.PowerShell_profile.ps1",
                folder(program)
            ),
            "$PROFILE"
        );
        assert_eq!(
            got.function, "fn-from-profile",
            "a function of the profile's profile"
        );
        assert_eq!(
            got.variable, "var-from-profile",
            "a variable of the profile's profile"
        );
        assert!(
            got.history.starts_with(&home),
            "the PSReadLine history path {:?} is under the profile home {home:?}",
            got.history
        );
        assert!(
            got.history_saved,
            "the typed line is in the profile's history file"
        );
    }

    fn programs() -> Vec<String> {
        let mut list = vec!["powershell.exe".to_owned()];
        if let Some(pwsh) = std::env::var_os("LUNETERM_TEST_PWSH7") {
            list.push(pwsh.to_string_lossy().into_owned());
        } else {
            println!("not run: pwsh 7 (LUNETERM_TEST_PWSH7 names none)");
        }
        list
    }

    #[test]
    fn the_profile_home_is_home_profile_and_history_and_its_profile_runs() {
        for (n, program) in programs().iter().enumerate() {
            let s = Scratch::new(&format!("plain{n}"));
            let config_dir = s.0.join("cfg");
            let p = profile(Share::default());
            write_profile_of_the_profile(&config_dir, program, &p.id);
            let out = s.0.join("answer.txt");
            let got = run(program, &config_dir, &p, None, true, false, &out)
                .unwrap_or_else(|e| panic!("{program}: {e}"));
            check(program, &config_dir, &p, &got);
            assert_eq!(got.real_ran, "MISSING", "nothing is shared");
        }
    }

    /// `New-Item -Path $PROFILE -Type File -Force` leaves an empty profile: the tab starts with
    /// no error (the loader evaluated `$null` once, and printed the parameter-binding error).
    #[test]
    fn an_empty_profile_of_the_profile_starts_without_an_error() {
        for (n, program) in programs().iter().enumerate() {
            let s = Scratch::new(&format!("empty{n}"));
            let config_dir = s.0.join("cfg");
            let p = profile(Share::default());
            let dir = home_dir(&config_dir, &p.id)
                .join("Documents")
                .join(folder(program));
            fs::create_dir_all(&dir).expect("profile folder");
            fs::write(dir.join("Microsoft.PowerShell_profile.ps1"), "").expect("empty profile");
            let out = s.0.join("answer.txt");
            let got = run(program, &config_dir, &p, None, true, false, &out)
                .unwrap_or_else(|e| panic!("{program}: {e}"));
            assert_eq!(got.function, "MISSING", "{program}: nothing was defined");
            for error in ["Cannot bind", "Invoke-Expression", "ParameterBinding"] {
                assert!(
                    !got.screen.contains(error),
                    "{program}: the tab printed an error ({error:?})"
                );
            }
        }
    }

    #[test]
    fn a_home_with_a_quote_and_a_space_in_its_path_works() {
        for (n, program) in programs().iter().enumerate() {
            let s = Scratch::new(&format!("quote{n}"));
            // A quote of each kind PowerShell reads as one, and a space.
            let config_dir = s.0.join("o'brien \u{2019}s cfg");
            let p = profile(Share::default());
            write_profile_of_the_profile(&config_dir, program, &p.id);
            let out = s.0.join("answer.txt");
            let got = run(program, &config_dir, &p, None, false, false, &out)
                .unwrap_or_else(|e| panic!("{program}: {e}"));
            check(program, &config_dir, &p, &got);
        }
    }

    #[test]
    fn a_shared_profile_runs_with_the_real_home_and_gives_it_back() {
        for (n, program) in programs().iter().enumerate() {
            let s = Scratch::new(&format!("shared{n}"));
            let config_dir = s.0.join("cfg");
            let real_home = s.0.join("real home");
            let docs = real_home.join("Documents");
            let real_profile_dir = docs.join(folder(program));
            fs::create_dir_all(&real_profile_dir).expect("real profile folder");
            fs::write(
                real_profile_dir.join("Microsoft.PowerShell_profile.ps1"),
                "$LtReal = \"real-ran:$HOME\"\r\n",
            )
            .expect("write real profile");
            let real = RealPaths::detect(&config_dir, Some(real_home.clone()), None, Some(docs))
                .expect("real paths");
            let p = profile(Share {
                powershell: true,
                ..Share::default()
            });
            let out = s.0.join("answer.txt");
            let got = run(program, &config_dir, &p, Some(&real), true, true, &out)
                .unwrap_or_else(|e| panic!("{program}: {e}"));
            assert_eq!(
                got.real_ran,
                format!("real-ran:{}", real_home.display()),
                "the real profile ran, with the real home"
            );
            let home = home_dir(&config_dir, &p.id).display().to_string();
            assert_eq!(
                got.home_var, home,
                "$HOME is the profile's again afterwards"
            );
            assert_eq!(
                got.userprofile, home,
                "$env:USERPROFILE is the profile's again"
            );
            assert!(got.history.starts_with(&home), "history {:?}", got.history);
            assert!(
                got.history_saved,
                "the typed line is in the profile's history file"
            );
        }
    }
}
