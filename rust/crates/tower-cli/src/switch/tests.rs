//! A scratch home, with a space in its path, and an invented Swift app. Nothing
//! here asks the real system what runs, or touches this user's files.

use super::*;
use std::cell::RefCell;
use std::os::unix::fs::{symlink, PermissionsExt};
use tower_core::snapshot::{apple_now, iso_utc};

struct Home {
    root: PathBuf,
    running: RefCell<Result<Running, String>>,
    state: RefCell<AgentState>,
}

fn now_unix() -> f64 {
    apple_now() + tower_core::APPLE_EPOCH_OFFSET
}

impl Home {
    fn new(name: &str) -> Home {
        let root = std::env::temp_dir().join(format!("tower switch {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in [".local/bin", "Library/LaunchAgents", "Applications/Tower.app/Contents/MacOS", "Applications/Tower-rs.app/Contents/MacOS"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let home = Home { root, running: RefCell::new(Ok(Running::default())), state: RefCell::new(AgentState::On) };
        home.write(&home.rust(), &RUST.mark());
        home.swift_says("exit 9");
        symlink(home.swift(), home.link()).unwrap();
        home
    }

    fn swift(&self) -> PathBuf {
        self.root.join("Applications/Tower.app/Contents/MacOS/Tower")
    }
    fn rust(&self) -> PathBuf {
        self.root.join("Applications/Tower-rs.app/Contents/MacOS/tower-rs")
    }
    fn link(&self) -> PathBuf {
        self.root.join(".local/bin/tower")
    }
    fn write(&self, path: &Path, content: &[u8]) {
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The Swift app as a shell script that carries its mark.
    fn swift_says(&self, body: &str) {
        let mark = String::from_utf8(SWIFT.mark()).unwrap();
        self.write(&self.swift(), format!("#!/bin/sh\n# {mark}\ncd '{}'\n{body}\n", self.root.display()).as_bytes());
    }

    /// Run through the shell: macOS can hold up the first start of a new file for
    /// many seconds, and every one of these is new.
    fn server(program: &Path) -> Command {
        let mut command = Command::new("/bin/sh");
        command.arg(program).arg("mcp");
        command
    }

    /// Answers every question once, then does `last`.
    fn answers(&self, due_in: f64, last: &str) {
        let at = |secs: f64| iso_utc(apple_now() + secs);
        let seats = serde_json::json!({"jsonrpc": "2.0", "id": 2, "result": {"structuredContent": {
            "generatedAt": at(0.0), "retentionEnabled": true, "unreadable": [], "retained": [{
                "email": "seat@example.com", "service": "svc", "hasRefreshToken": true, "decision": "fresh",
                "dueAt": at(due_in), "expiresAt": at(due_in + 1_800.0), "expired": false}]}}});
        let accounts = serde_json::json!({"jsonrpc": "2.0", "id": 3, "result": {"structuredContent": {
            "generatedAt": at(0.0), "accounts": [{"provider": "claude", "email": "seat@example.com",
                "isActive": false, "needsLogin": false, "lastError": null}]}}});
        self.swift_says(&format!(
            "[ \"$1\" = mcp ] || exit 8\nread q; echo '{{\"id\":1,\"result\":{{}}}}'\nread q; read q; echo '{seats}'\nread q; echo '{accounts}'\n{last}"
        ));
    }

    fn agent(&self, name: &str, args: &[&str]) -> PathBuf {
        let file = self.root.join("Library/LaunchAgents").join(name);
        let mut job = plist::Dictionary::new();
        job.insert("ProgramArguments".into(), plist::Value::Array(args.iter().map(|a| (*a).into()).collect()));
        plist::Value::Dictionary(job).to_file_xml(&file).unwrap();
        file
    }

    fn with<T>(&self, act: impl FnOnce(&Mac) -> T) -> T {
        act(&Mac {
            home: self.root.clone(),
            agent_folders: vec![self.root.join("Library/LaunchAgents"), self.root.join("not there")],
            running: &|_| self.running.borrow().clone(),
            agent_state: &|_| *self.state.borrow(),
            server: &Home::server,
        })
    }
    fn switch(&self) -> Result<String, String> {
        self.with(|mac| to_rust(mac, &self.rust()))
    }
    fn back(&self) -> Result<String, String> {
        self.with(to_swift)
    }
    fn check(&self) -> Result<String, String> {
        self.with(|mac| check(mac, Ok(vec![None, Some(-25308)]), now_unix))
    }
    fn points_at(&self) -> PathBuf {
        self.link().read_link().unwrap()
    }
    fn refuses(&self, what: &str, words: &str) {
        let before = self.points_at();
        for (verb, said) in [("switch", self.switch()), ("switch back", self.back())] {
            let said = said.expect_err(&format!("{verb} accepted: {what}"));
            assert!(said.contains(words), "{verb}, {what}: {said}");
            assert_eq!(said.lines().count(), 1, "one plain line: {said}");
        }
        assert_eq!(self.points_at(), before, "{what} changed the link");
        assert!(!self.link().with_file_name(".tower.next").is_symlink(), "{what} left something behind");
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// It must not promise what it cannot see, and must name the proof.
fn honest(said: &str) {
    let low = said.to_lowercase();
    assert!(!low.contains("safe") && !low.contains("proven"), "{said}");
    assert!(said.contains("Not established") && low.contains("and in") && said.contains("that is the proof") | said.contains("is the proof"), "{said}");
}

#[test]
fn the_switch_and_the_way_back_change_one_link() {
    let home = Home::new("both ways");
    *home.running.borrow_mut() = Ok(Running { servers: 2, ..Default::default() });
    let said = home.switch().unwrap();
    assert_eq!(home.points_at(), home.rust());
    assert!(said.contains("now points at the Rust app") && said.contains("2 `tower mcp` server(s) still run it"), "{said}");
    let back = said.split("To go back").nth(1).unwrap();
    assert!(back.contains("tower-rs login-item off") && back.contains("tower-rs switch back"), "{back}");
    honest(&said);
    assert!(home.switch().unwrap().contains("already points at the Rust app. Nothing was changed"));

    // The way back waits for every Rust process, servers too: a server left running
    // would renew the same seat as the Swift app.
    assert!(home.back().unwrap_err().contains("still run the Rust app"));
    assert_eq!(home.points_at(), home.rust());
    *home.running.borrow_mut() = Ok(Running::default());
    let said = home.back().unwrap();
    assert_eq!(home.points_at(), home.swift());
    assert!(said.contains("now points at the Swift app"), "{said}");
    honest(&said);
    assert!(home.back().unwrap().contains("already points at the Swift app. Nothing was changed"));
}

#[test]
fn a_running_app_or_an_unreadable_process_refuses() {
    let home = Home::new("running");
    *home.running.borrow_mut() = Ok(Running { others: 1, ..Default::default() });
    home.refuses("the old app runs", "still runs. Quit it from its menu first");
    *home.running.borrow_mut() = Ok(Running { unclear: vec!["? (process 7): denied".into()], ..Default::default() });
    home.refuses("a process that does not read", "could not read what these processes run");
    *home.running.borrow_mut() = Err("cannot list the processes".into());
    home.refuses("no process list", "cannot list the processes");
}

/// Whatever it does with it: the text is enough, and nothing in it is interpreted.
#[test]
fn an_agent_that_mentions_tower_refuses_until_it_is_off() {
    let home = Home::new("agents");
    home.agent("other.plist", &["/usr/bin/true", "x"]);
    home.agent("gone.plist", &["/not/there"]);
    home.agent("shell.plist", &["/bin/sh", "-c", "echo $WHERE > \"$HOME/log\"; it's unfinished"]);
    std::fs::write(home.root.join("Library/LaunchAgents/notes.txt"), "Tower").unwrap();
    home.switch().unwrap();
    home.back().unwrap();

    let swift = home.swift().display().to_string();
    for command in [
        vec![swift.as_str()],
        vec![&swift, "mcp"],
        vec!["/usr/bin/env", "--name", "tower", "--", "node"],
        vec!["/usr/bin/open", "-a", "Tower"],
        vec!["/usr/bin/open", "-b", "ai.yonyon.tower"],
        vec!["/usr/bin/open", "-b", "ai.yonatan-hq.claude-limits"],
        vec!["/usr/bin/osascript", "-e", "tell application \"Tower\" to activate"],
        vec!["/bin/sh", "-c", "osascript -e 'tell application \"Tower\" to activate'"],
        vec!["/bin/sh", "-c", "exec '/Applications/Tower Beta.app/Contents/MacOS/Tower' mcp"],
        vec!["/bin/sh", "-c", "$HOME_BIN/Tower"],
        vec!["/bin/sh", "-c", "exec $APPS/Tower\\\n Beta.app/Contents/MacOS/Limits"],
    ] {
        home.agent("a.plist", &command);
        for state in [AgentState::On, AgentState::NoAnswer] {
            *home.state.borrow_mut() = state;
            home.refuses(&format!("{command:?}"), "a.plist mentions Tower, and macOS");
        }
        *home.state.borrow_mut() = AgentState::NotAllowed;
        home.switch().unwrap();
        home.back().unwrap();
    }
    *home.state.borrow_mut() = AgentState::On;
    // Anywhere in the file, and a renamed app by what it is.
    let file = home.agent("a.plist", &["/usr/bin/true"]);
    let mut job = plist::Value::from_file(&file).unwrap().into_dictionary().unwrap();
    let env = plist::Dictionary::from_iter([("TOWER_HOME", plist::Value::from("x"))]);
    job.insert("EnvironmentVariables".into(), plist::Value::Dictionary(env));
    plist::Value::Dictionary(job).to_file_xml(&file).unwrap();
    home.refuses("a variable's name", "mentions Tower");
    let renamed = std::env::temp_dir().join(format!("limits-{}", std::process::id()));
    for app in [&SWIFT, &RUST] {
        home.write(&renamed, &app.mark());
        home.agent("a.plist", &[renamed.to_str().unwrap()]);
        home.refuses("a renamed app", "mentions Tower");
    }
    std::fs::set_permissions(&renamed, std::fs::Permissions::from_mode(0o000)).unwrap();
    home.refuses("a program that does not read", "does not read");
    std::fs::remove_file(&renamed).unwrap();

    std::fs::write(home.root.join("Library/LaunchAgents/a.plist"), "garbage").unwrap();
    home.refuses("an agent file that does not read", "could not read");
    std::fs::remove_dir_all(home.root.join("Library/LaunchAgents")).unwrap();
    std::fs::write(home.root.join("Library/LaunchAgents"), "").unwrap();
    home.refuses("an agent folder that does not read", "could not read the folder");
}

/// A server that starts between the first look and the last one still stops the way
/// back: the last look before the link moves is the one that counts.
#[test]
fn the_way_back_counts_the_servers_on_its_last_look() {
    let home = Home::new("late server");
    // A server that shows only after the link moved, or a look that does not read:
    // the link goes back to the Rust app and the way back refuses.
    let late = |n: usize| -> Result<Running, String> {
        let late = n > 1;
        Ok(Running { servers: usize::from(late), server_pids: if late { vec![4242] } else { vec![] }, ..Default::default() })
    };
    let blind = |n: usize| -> Result<Running, String> {
        if n > 1 { Err("cannot list the processes".to_string()) } else { Ok(Running::default()) }
    };
    let other = |n: usize| -> Result<Running, String> { Ok(Running { others: usize::from(n > 1), ..Default::default() }) };
    for (what, look, words) in [
        ("a late server", &late as &dyn Fn(usize) -> Result<Running, String>, "4242"),
        ("a blind look", &blind, "cannot list the processes"),
        ("a late app or command", &other, "Rust app started while the link moved"),
    ] {
        home.switch().unwrap();
        let looks = std::cell::Cell::new(0);
        let said = home.with(|real| {
            let running = |_: &App| {
                looks.set(looks.get() + 1);
                look(looks.get())
            };
            to_swift(&Mac { running: &running, home: real.home.clone(), agent_folders: real.agent_folders.clone(), ..*real })
        });
        let why = said.expect_err(&format!("the way back passed {what}"));
        assert!(why.contains(words) && why.contains("put back"), "{what}: {why}");
        assert_eq!(home.points_at(), home.rust(), "{what}: the link stayed at the Swift app");
    }
    // A server on the look before the move refuses before anything moves.
    *home.running.borrow_mut() = Ok(Running { servers: 1, ..Default::default() });
    assert!(home.back().unwrap_err().contains("still run the Rust app"));
}

/// Reading the LaunchAgents takes time, and a server can start meanwhile. The look
/// at the processes comes after it, right before the link moves.
#[test]
fn a_server_that_starts_while_the_agents_are_read_is_seen() {
    let home = Home::new("agents then look");
    home.switch().unwrap();
    home.agent("a.plist", &[home.swift().to_str().unwrap()]);
    let started = std::cell::Cell::new(false);
    let said = home.with(|real| {
        let state = |_: &Path| {
            started.set(true);
            AgentState::NotAllowed
        };
        let running = |_: &App| Ok(Running { servers: usize::from(started.get()), ..Default::default() });
        to_swift(&Mac {
            running: &running,
            agent_state: &state,
            home: real.home.clone(),
            agent_folders: real.agent_folders.clone(),
            ..*real
        })
    });
    assert!(said.expect_err("a server that started during the agent read passed").contains("still run the Rust app"));
    assert_eq!(home.points_at(), home.rust());
}

/// Each direction names the app whose agents may come back.
#[test]
fn a_refused_agent_goes_back_only_for_the_app_the_link_leads_to() {
    let home = Home::new("agent per way");
    home.agent("a.plist", &[home.swift().to_str().unwrap()]);
    assert!(home.switch().unwrap_err().contains("only if it starts the Rust app"));
    std::fs::remove_file(home.root.join("Library/LaunchAgents/a.plist")).unwrap();
    home.switch().unwrap();
    home.agent("a.plist", &[home.rust().to_str().unwrap()]);
    let said = home.back().unwrap_err();
    assert!(said.contains("only if it starts the Swift app") && !said.contains("Rust app\""), "{said}");
}

/// The refusal never tells to put back a file that starts the Swift app.
#[test]
fn a_refused_agent_goes_back_only_if_it_starts_the_rust_app() {
    let home = Home::new("put back");
    home.agent("a.plist", &[home.swift().to_str().unwrap()]);
    let said = home.switch().unwrap_err();
    assert!(!said.contains("can go back when the switch is done"), "{said}");
    assert!(said.contains("only if it starts the Rust app"), "{said}");
}

/// The README turns the Rust app's own agent on before the end. That one file passes,
/// exactly as this app writes it, and only on the way to the Rust app.
#[test]
fn only_our_own_agent_letter_for_letter_is_let_through() {
    let home = Home::new("ours");
    let ours = login_item::agent_path(&home.root);
    let text = login_item::agent_plist(&home.rust());
    std::fs::write(&ours, &text).unwrap();
    home.switch().unwrap();
    home.with(|mac| swift_is_gone(mac, &home.rust())).unwrap();
    assert!(home.back().unwrap_err().contains("mentions Tower"), "the way back with the Rust app still on");
    for changed in [text.replace("<string>ui</string>", "<string>mcp</string>"), login_item::agent_plist(&home.swift())] {
        std::fs::write(&ours, changed).unwrap();
        assert!(home.switch().unwrap_err().contains("mentions Tower"));
    }
    std::fs::rename(&ours, ours.with_file_name("copy.plist")).unwrap();
    std::fs::write(ours.with_file_name("copy.plist"), &text).unwrap();
    assert!(home.switch().unwrap_err().contains("copy.plist"));
}

/// Before the seats are this app's for good, nothing may start the other one again.
#[test]
fn final_refuses_while_anything_could_start_the_swift_app() {
    let home = Home::new("final");
    let gone = || home.with(|mac| swift_is_gone(mac, &home.rust()));
    assert!(gone().unwrap_err().contains("still leads to the Swift app"));
    home.switch().unwrap();
    gone().unwrap();

    *home.running.borrow_mut() = Ok(Running { servers: 1, ..Default::default() });
    assert!(gone().unwrap_err().contains("still run the Swift app"));
    *home.running.borrow_mut() = Ok(Running::default());

    let agent = home.agent("a.plist", &[home.swift().to_str().unwrap()]);
    assert!(gone().unwrap_err().contains("macOS says it is on"));
    *home.state.borrow_mut() = AgentState::NotAllowed;
    gone().unwrap();
    std::fs::remove_file(agent).unwrap();

    std::fs::remove_file(home.link()).unwrap();
    gone().unwrap();
    symlink(home.root.join("gone"), home.link()).unwrap();
    assert!(gone().unwrap_err().contains("could not read what"));
}

/// What macOS said for agents that are there and run, where it does not answer.
#[test]
fn only_a_plain_on_or_off_is_an_answer() {
    assert_eq!([0, 1, 2, 3, 9].map(state_of), [
        AgentState::NoAnswer, AgentState::On, AgentState::NotAllowed, AgentState::NoAnswer, AgentState::NoAnswer,
    ]);
    assert_eq!(agent_state(Path::new("/not/there.plist")), AgentState::NoAnswer);
}

#[test]
fn a_link_that_is_not_one_of_ours_is_left_alone() {
    let home = Home::new("links");
    let elsewhere = home.root.join("elsewhere");
    home.write(&elsewhere, b"another program");
    let relink_to = |to: &Path| {
        std::fs::remove_file(home.link()).unwrap();
        symlink(to, home.link()).unwrap();
    };
    relink_to(&elsewhere);
    home.refuses("a link to something else", "points at neither Tower");
    relink_to(&home.root.join("gone"));
    home.refuses("a link to nothing", "could not read what");
    std::fs::remove_file(home.link()).unwrap();
    for said in [home.switch(), home.back()] {
        assert!(said.unwrap_err().contains("could not read"), "no link");
    }
    home.write(&home.link(), b"a file");
    for said in [home.switch(), home.back()] {
        assert!(said.unwrap_err().contains("is not a link"), "a file");
    }
    assert_eq!(std::fs::read(home.link()).unwrap(), b"a file");
}

#[test]
fn the_link_never_points_at_a_build_that_is_not_installed_or_not_the_app() {
    let home = Home::new("targets");
    let build = home.root.join("dist/Tower-rs.app/Contents/MacOS");
    std::fs::create_dir_all(&build).unwrap();
    home.write(&build.join("tower-rs"), &RUST.mark());
    let said = home.with(|mac| to_rust(mac, &build.join("tower-rs"))).unwrap_err();
    assert!(said.contains("run this from the installed app"), "{said}");
    home.write(&home.rust(), b"something else by that name");
    assert!(home.switch().unwrap_err().contains("is not the Rust app"));
    home.switch().unwrap_err();
    home.write(&home.rust(), &RUST.mark());
    // Nothing is switched that could not be switched back.
    let other = home.root.join("build/Tower");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    home.write(&other, &SWIFT.mark());
    std::fs::remove_file(home.link()).unwrap();
    symlink(&other, home.link()).unwrap();
    assert!(home.switch().unwrap_err().contains("another copy of the Swift app"));
    assert_eq!(home.points_at(), other);
    std::fs::remove_file(home.link()).unwrap();
    symlink(home.swift(), home.link()).unwrap();
    for program in [home.swift(), home.rust()] {
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(home.switch().unwrap_err().contains("is not allowed to run"), "{}", program.display());
        if program == home.swift() {
            assert!(home.back().unwrap_err().contains("is not allowed to run"));
        }
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    home.write(&home.swift(), b"another app called Tower");
    assert!(home.switch().unwrap_err().contains("could not find the Swift app"));
    assert!(home.back().unwrap_err().contains("could not find the Swift app"));
    assert_eq!(home.points_at(), home.swift());
}

/// `tower` is the old link or the new one, never missing, wherever it stops.
#[test]
fn a_stop_at_any_point_leaves_a_whole_link_and_a_run_that_works() {
    for (point, left) in [("before the rename", false), ("after the rename", true)] {
        let home = Home::new(point);
        let (old, new) = (home.swift(), home.rust());
        let stopped = relink(&home.link(), &old, &new, &|at| if at == point { Err("stopped".into()) } else { Ok(()) });
        assert_eq!(stopped.unwrap_err(), "stopped");
        assert_eq!(home.points_at(), if left { new.clone() } else { old }, "{point}");
        home.switch().unwrap();
        assert_eq!(home.points_at(), new);
        assert!(!home.link().with_file_name(".tower.next").is_symlink());
    }
}

#[test]
fn a_link_that_changed_in_between_or_a_file_in_the_way_is_left_alone() {
    let home = Home::new("race");
    let other = home.root.join("other");
    let said = relink(&home.link(), &home.swift(), &home.rust(), &|at| {
        if at == "before the rename" {
            std::fs::remove_file(home.link()).unwrap();
            symlink(&other, home.link()).unwrap();
        }
        Ok(())
    });
    assert!(said.unwrap_err().contains("changed in the meantime"));
    assert_eq!(home.points_at(), other);
    let next = home.link().with_file_name(".tower.next");
    assert!(!next.is_symlink());
    std::fs::write(&next, "mine").unwrap();
    assert!(relink(&home.link(), &other, &home.rust(), &|_| Ok(())).unwrap_err().contains("is in the way"));
    assert_eq!(std::fs::read(&next).unwrap(), b"mine");
}

// ---- check -----------------------------------------------------------------------

#[test]
fn check_says_what_it_read_and_what_it_cannot_see() {
    let home = Home::new("check");
    home.answers(3_600.0, "exit 0");
    let said = home.check().unwrap();
    assert!(said.contains("no seat is due for renewal in the next 15 minutes"), "{said}");
    assert!(said.contains("renews a seat early") && said.contains("one sign-in"), "{said}");
    assert!(said.contains("1 of the Swift app's 2 saved copies"), "{said}");
    assert!(!said.contains('@'), "no seat is named: {said}");
    honest(&said);
    assert_eq!(home.points_at(), home.swift());
    home.answers(840.0, "exit 0");
    assert!(home.check().unwrap_err().contains("due for renewal now or soon"), "14 minutes");
}

#[test]
fn the_real_server_is_the_program_with_one_word() {
    let command = server(Path::new("/a b/Tower"));
    assert_eq!(command.get_program(), "/a b/Tower");
    assert_eq!(command.get_args().collect::<Vec<_>>(), ["mcp"]);
}

#[test]
fn check_tells_what_re_trust_will_meet() {
    assert!(bundle_line(Ok(vec![Some(-25293), None])).contains("refuses 1 of the Swift app's 2 saved copies"));
    assert!(bundle_line(Ok(vec![Some(-25308)])).contains("ask about 1 of the Swift app's 1"));
    assert!(bundle_line(Ok(vec![])).contains("nothing to copy"));
    assert!(bundle_line(Err("list failed".into())).contains("could not read"));
}

#[test]
fn a_server_that_fails_or_says_too_much_or_too_little_refuses() {
    let home = Home::new("server");
    for (last, words) in [
        ("exit 3", "failed (exit status: 3)"),
        ("echo '{\"id\":2,\"result\":{}}'; exit 0", "more than once"),
        ("echo '{\"id\":1,\"result\":{}}'; exit 0", "more than once"),
        ("echo 'not json'; exit 0", "could not read the Swift app's answer"),
        ("while :; do echo '{}'; done", "did not end in time, so it was ended"),
        ("kill -ALRM $$", "failed (signal: 14"),
    ] {
        home.answers(3_600.0, last);
        let limits = Limits { end: Duration::from_secs(1), ..LIMITS };
        let said = ask(Home::server(&home.swift()), limits).expect_err(last);
        assert!(said.contains(words), "{last}: {said}");
    }
    home.answers(3_600.0, "exit 0");
    let good = std::fs::read_to_string(home.swift()).unwrap();
    for error in ["{\"id\":1,\"error\":{\"code\":-1}}", "{\"id\":1,\"result\":{},\"error\":{\"code\":-1}}"] {
        home.write(&home.swift(), good.replace("{\"id\":1,\"result\":{}}", error).as_bytes());
        assert!(home.check().unwrap_err().contains("with an error"), "{error}");
    }
    home.swift_says("read q; echo '{\"id\":1,\"result\":{}}'; exit 0");
    assert!(home.check().unwrap_err().contains("ended early"));
}

/// At the limit in the middle of a question the server is not killed: it finishes.
#[test]
fn a_slow_answer_refuses_and_is_left_to_finish() {
    let home = Home::new("slow");
    home.swift_says("read q; echo '{\"id\":1,\"result\":{}}'; read q; read q; /bin/sleep 1; echo done > finished");
    let limits = Limits { answer: Duration::from_millis(500), ..LIMITS };
    let said = ask(Home::server(&home.swift()), limits).unwrap_err();
    assert!(said.contains("did not answer within") && said.contains("It has ended") && said.contains("one sign-in"), "{said}");
    assert!(home.root.join("finished").exists(), "it was killed in the middle of a question");
}

/// One line without end must not be kept until the memory is full.
#[test]
fn a_line_without_end_is_cut_off() {
    let home = Home::new("endless");
    home.swift_says("read q; exec /usr/bin/tr '\\0' x < /dev/zero");
    let start = Instant::now();
    let said = ask(Home::server(&home.swift()), LIMITS).unwrap_err();
    assert!(said.contains("could not read the Swift app's answer"), "{said}");
    assert!(start.elapsed() < LIMITS.answer, "it was kept until the time was up");
}

/// However fast it talks: a line that waits does not count once the time is up.
#[test]
fn no_line_is_taken_after_the_deadline() {
    let (say, lines) = sync_channel(1);
    say.send("one more").unwrap();
    assert_eq!(next(&lines, Instant::now()), Err(RecvTimeoutError::Timeout));
    assert_eq!(next(&lines, Instant::now() + Duration::from_secs(60)), Ok("one more"));
}

/// Talking without end is not an answer, and does not hold the limit off.
#[test]
fn a_server_that_never_stops_talking_meets_the_limit() {
    let home = Home::new("talk");
    home.swift_says("read q; while :; do echo '{\"note\":1}'; done");
    let limits = Limits { answer: Duration::from_millis(500), ..LIMITS };
    let start = Instant::now();
    let said = ask(Home::server(&home.swift()), limits).unwrap_err();
    assert!(said.contains("did not answer within"), "{said}");
    assert!(start.elapsed() < Duration::from_secs(15));
}

/// Every question answered and it still does not end: only then is it ended, and
/// only the one that was started here.
#[test]
fn a_server_that_does_not_end_after_its_answers_is_ended() {
    let home = Home::new("stuck");
    home.answers(3_600.0, "echo $$ > pid; exec /bin/sleep 60");
    let mut bystander = Command::new("/bin/sleep").arg("60").spawn().unwrap();
    let limits = Limits { end: Duration::from_millis(500), ..LIMITS };
    let said = ask(Home::server(&home.swift()), limits).unwrap_err();
    assert!(said.contains("so it was ended") && said.contains("one sign-in"), "{said}");
    let pid = std::fs::read_to_string(home.root.join("pid")).unwrap();
    let alive = Command::new("/bin/kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap();
    assert!(!alive.success(), "it still runs");
    assert!(bystander.try_wait().unwrap().is_none(), "another process was ended");
    let _ = bystander.kill();
    let _ = bystander.wait();
}
