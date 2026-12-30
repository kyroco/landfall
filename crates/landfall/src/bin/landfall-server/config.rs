//! `landfall-server config`: a screen in the terminal that shows every setting,
//! the server's own options and the repository's `landfall.toml`, and changes
//! them (ADR-0075). The server's options are saved in the clone, where a running
//! server sees them. A change to `landfall.toml` is a commit of its own, pushed
//! to the shared branch from a copy made for it, so the owner's own branches and
//! files never move.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use landfall_core::{CommitId, GitWork};

use crate::keys::{Key, Keys, say};
use crate::saved::Options;
use crate::toml_file::{self, AFTER, AFTER_CHECKS, CHECKS, CHECKS_FROM, Change, Settings, To};
use crate::watch::{self, Color, Line};
use crate::{Place, git, stay_up};

/// How wide the names of the settings are, so their values start in one column.
const NAMES: usize = 30;
/// How many helpers fix broken tests when the owner turns that on and names no number.
const HELPERS: &str = "3";
/// How often a change is put on top of somebody else's before the owner is asked to save again.
const TRIES: usize = 5;

#[derive(Clone, Copy, PartialEq)]
enum Id {
    Branch,
    Remote,
    Every,
    Limit,
    Key,
    Data,
    StayUp,
    Unsandboxed,
    MayRun,
    Runners,
    Together,
    Fix,
    Helpers,
    List,
    Run,
    AfterChecks,
    AgentChecks,
    AgentList,
    AgentRun,
}

#[derive(Clone, PartialEq)]
enum Set {
    Text(String),
    On(bool),
    /// Checks, each its name and its command. The commands the fixing agent may run are kept the same way, with no names.
    Checks(Vec<(String, String)>),
}

/// One setting on the screen: its value as saved, and as the owner has it now.
struct Row {
    id: Id,
    name: &'static str,
    saved: Set,
    now: Set,
}

impl Row {
    fn new(id: Id, name: &'static str, set: Set) -> Self {
        Row {
            id,
            name,
            saved: set.clone(),
            now: set,
        }
    }

    fn changed(&self) -> bool {
        self.saved != self.now
    }

    fn of_server(&self) -> bool {
        (self.id as usize) < Id::Runners as usize
    }

    /// The words in place of a value that is not set.
    fn unset(&self) -> &'static str {
        match self.id {
            Id::Key => "(this computer's sign-in)",
            Id::Branch => "(landing, or the default branch)",
            Id::MayRun => "nothing more",
            _ => "(not set)",
        }
    }
}

/// Text being typed, and where in it the next letter goes.
struct Edit {
    text: Vec<char>,
    at: usize,
}

impl Edit {
    fn insert(&mut self, text: impl IntoIterator<Item = char>) {
        for letter in text {
            self.text.insert(self.at, letter);
            self.at += 1;
        }
    }

    /// The part that fits in `columns` with the cursor in it, and the cursor's column there.
    fn shown(&self, columns: usize) -> (String, usize) {
        let text: Vec<char> = self
            .text
            .iter()
            .map(|letter| if *letter == '\n' { '↵' } else { *letter })
            .collect();
        let taken = |from: usize| width(&text[from..self.at]);
        let mut from = 0;
        while from < self.at && taken(from) >= columns {
            from += 1;
        }
        (text[from..].iter().collect(), taken(from))
    }
}

/// The shared branch this screen reads landfall.toml from and lands it on.
struct Shared {
    remote: String,
    url: String,
    branch: String,
}

/// A folder of the screen's own, gone when the screen is.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Screen<'a> {
    place: &'a Place,
    own: PathBuf,
    title: String,
    /// Every name a server of this clone could go by, one or more for each of its remotes.
    names: Vec<String>,
    /// The options the running server says it runs with.
    running: Option<Options>,
    rows: Vec<Row>,
    /// Which of the rows is chosen.
    at: usize,
    shared: Option<Shared>,
    /// Whether the owner ever chose the branch, or the server picks it.
    chosen: bool,
    /// Whether that branch is only the one an older setup names for the remote as it was.
    from_setup: bool,
    /// Why the repository's half cannot be changed.
    fault: Option<String>,
    copy: Scratch,
    /// What the last thing done had to say.
    said: Vec<String>,
    keys: Option<Keys>,
    gone: bool,
}

/// Refuses to run where nobody can press a key.
pub(crate) fn terminal() -> Result<(), String> {
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        return Ok(());
    }
    Err("landfall-server config needs a terminal. To set an option from a script, give it to landfall-server start.".to_string())
}

/// Shows the screen until the owner leaves it.
pub(crate) fn config(place: &Place) -> Result<(), String> {
    // A terminal that is closed is found at the next key, so the screen's own folder is still taken away.
    // SAFETY: ignoring a signal runs no code of this program.
    unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
    let mut screen = Screen::open(place)?;
    screen.keys = Some(Keys::take()?);
    screen.rows();
    // The terminal's own screen comes back first, and keeps what was said last.
    screen.keys = None;
    for sentence in &screen.said {
        println!("{sentence}");
    }
    Ok(())
}

fn text(id: Id, options: &Options, place: &Place) -> Set {
    let or = |set: &Option<String>, default: String| set.clone().unwrap_or(default);
    Set::Text(match id {
        Id::Branch => or(&options.branch, String::new()),
        Id::Remote => options.remote().to_string(),
        Id::Every => or(&options.check_github_every, every()),
        Id::Limit => or(&options.agent_limit, limit()),
        Id::Key => or(&options.ssh_key, String::new()),
        Id::Data => {
            let data = options.data.as_ref().map_or(place.own(), PathBuf::from);
            let short = data.strip_prefix(place.folder()).unwrap_or(&data);
            short.display().to_string()
        }
        Id::MayRun => {
            let commands = options.fixing_agent_may_run.iter();
            let unnamed = commands.map(|command| (String::new(), command.clone()));
            return Set::Checks(unnamed.collect());
        }
        _ => return Set::On(options.agents_run_tests_without_sandbox),
    })
}

/// The default of --check-github-every, as typed.
fn every() -> String {
    format!("{}s", landfall_door::remote::EVERY.as_secs())
}

/// The default of --agent-limit, as typed.
fn limit() -> String {
    format!("{}m", landfall_merge::LIMIT.as_secs() / 60)
}

impl<'a> Screen<'a> {
    fn open(place: &'a Place) -> Result<Self, String> {
        let own = place.own();
        let mut names: Vec<String> = vec![];
        for remote in git(place.folder(), &["remote"], None)
            .unwrap_or_default()
            .lines()
        {
            if let Ok(url) = crate::remote_url(place, remote) {
                names.extend(crate::names(place, &url));
            }
        }
        names.dedup();
        let whole = |folder: &Path| std::fs::canonicalize(folder).ok();
        let here = |folder: &String| whole(Path::new(folder)) == whole(place.folder());
        let used = crate::remote_url(place, place.options.remote())
            .map(|url| crate::names(place, &url))
            .unwrap_or_default();
        if let Some(folder) = used
            .iter()
            .filter_map(|name| crate::served_in(name))
            .find(|folder| !here(folder))
        {
            return Err(format!(
                "The server of this repository runs in another clone, and its settings are kept there. Run: landfall-server config --repo {}",
                crate::shell_word(&folder)
            ));
        }
        // Another clone may serve another of the remotes, which is no concern of this one's.
        names.retain(|name| crate::served_in(name).is_none_or(|folder| here(&folder)));
        let served = names.iter().any(|name| crate::served_in(name).is_some());
        // An older server keeps its options where this screen cannot read them, and saving here would lose them.
        if place.saved.is_none() && (served || stay_up::is_set_up(place.folder())) {
            return Err("The server of this clone was started by an older Landfall, which does not say what its options are. A server goes on as this version by itself once it is idle, 10 minutes at most; if yours does not, stop it and start it again with its options. Then run landfall-server config again.".to_string());
        }
        let copy = Scratch(own.join(format!("config-{}.git", std::process::id())));
        let mut screen = Screen {
            place,
            own,
            title: place.name(),
            names,
            running: None,
            rows: vec![],
            at: 0,
            shared: None,
            chosen: place.options.branch.is_some(),
            from_setup: place.options.branch_from_setup,
            fault: None,
            copy,
            said: vec![],
            keys: None,
            gone: false,
        };
        screen.ask();
        let options = place.options.clone();
        for (id, name) in [
            (Id::Branch, "Land work on branch"),
            (Id::Remote, "Git remote"),
            (Id::Every, "Check GitHub every"),
            (Id::Limit, "Stop an agent or test after"),
            (Id::Key, "SSH key"),
            (Id::Data, "Data folder"),
        ] {
            screen
                .rows
                .push(Row::new(id, name, text(id, &options, place)));
        }
        screen.rows.push(Row::new(
            Id::StayUp,
            "Keep running in the background and after a restart",
            Set::On(stay_up::is_set_up(place.folder())),
        ));
        screen.rows.push(Row::new(
            Id::Unsandboxed,
            "Let agents run tests without a sandbox",
            text(Id::Unsandboxed, &options, place),
        ));
        screen.rows.push(Row::new(
            Id::MayRun,
            "The fixing agent may also run",
            text(Id::MayRun, &options, place),
        ));
        println!("Reading landfall.toml from {}...", options.remote());
        screen.load();
        Ok(screen)
    }

    fn row(&self, id: Id) -> Option<&Row> {
        self.rows.iter().find(|row| row.id == id)
    }

    /// The text of a setting as the owner has it now, empty when it is not set.
    fn typed(&self, id: Id) -> &str {
        match self.row(id).map(|row| &row.now) {
            Some(Set::Text(text)) => text,
            _ => "",
        }
    }

    fn on(&self, id: Id) -> bool {
        self.row(id).is_some_and(|row| row.now == Set::On(true))
    }

    /// How git signs in with the key named on the screen, when one is.
    fn ssh(&self) -> Option<String> {
        let key = self.typed(Id::Key);
        (!key.is_empty()).then(|| landfall_door::remote::ssh_command(Path::new(key)))
    }

    /// Asks the running server which options it runs with.
    fn ask(&mut self) {
        let sockets: Vec<PathBuf> = self
            .names
            .iter()
            .filter_map(|name| watch::socket(name).ok())
            .collect();
        self.running = watch::ask(&sockets)
            .ok()
            .flatten()
            .and_then(|told| told.options);
    }

    /// Whether a server runs for this repository, also one that still waits for its remote and answers nobody.
    fn serving(&self) -> bool {
        self.names
            .iter()
            .any(|name| crate::served_in(name).is_some())
    }

    /// Reads the repository's half anew from the shared branch.
    fn load(&mut self) {
        let chosen = self.rows[self.at].id;
        self.rows.retain(Row::of_server);
        self.fault = self.read().err();
        let still = self.rows.iter().position(|row| row.id == chosen);
        self.at = still.unwrap_or(0);
    }

    /// Whether the server lands on the branch the row says, also on the remote the screen says now.
    fn keeps_branch(&self) -> bool {
        let moved = self.row(Id::Remote).is_some_and(Row::changed);
        self.chosen && !(self.from_setup && moved)
    }

    /// The shared branch by what the screen says now.
    fn shared(&mut self) -> Result<Shared, String> {
        let remote = self.typed(Id::Remote).to_string();
        let url = crate::remote_url(self.place, &remote)?;
        let names = crate::names(self.place, &url);
        if let Some(name) = names
            .iter()
            .find(|name| name.starts_with("github.com/"))
            .or(names.last())
        {
            self.title = watch::title(name).0.to_string();
        }
        let changed = self.row(Id::Branch).is_some_and(Row::changed);
        let running = self
            .running
            .as_ref()
            .filter(|told| told.remote() == remote)
            .and_then(|told| told.branch.clone());
        let branch = if self.keeps_branch() || changed {
            self.typed(Id::Branch).to_string()
        } else if let Some(running) = running {
            running
        } else {
            landfall_door::branch::default_shared(&url, self.ssh().as_deref())?
        };
        // The branch the server picks by itself is shown, and is saved only if the owner changes it.
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == Id::Branch)
            && !row.changed()
        {
            *row = Row::new(row.id, row.name, Set::Text(branch.clone()));
        }
        Ok(Shared {
            remote,
            url,
            branch,
        })
    }

    fn read(&mut self) -> Result<(), String> {
        let shared = self.shared()?;
        let (_, _, text) = self.newest(&shared)?;
        let file = Settings::read(&text)?;
        let number = |name, default: usize| {
            Set::Text(file.number(AFTER, name).unwrap_or(default).to_string())
        };
        let command = |table, name| Set::Text(file.command(table, name).unwrap_or_default());
        let helpers = file.number(AFTER, "helpers");
        self.rows.extend([
            Row::new(
                Id::Runners,
                "Test runners",
                number("runners", landfall_merge::RUNNERS),
            ),
            Row::new(
                Id::Together,
                "Tests given to one command",
                number("together", landfall_merge::TOGETHER),
            ),
            Row::new(Id::Fix, "Fix broken tests", Set::On(helpers.is_some())),
            Row::new(
                Id::Helpers,
                "    Helpers, at most",
                Set::Text(helpers.map_or(HELPERS.to_string(), |most| most.to_string())),
            ),
            Row::new(Id::List, "List the tests with", command(AFTER, "list")),
            Row::new(Id::Run, "Run the tests with", command(AFTER, "run")),
            Row::new(
                Id::AfterChecks,
                "Checks after a landing",
                Set::Checks(file.checks(AFTER_CHECKS)),
            ),
            Row::new(
                Id::AgentChecks,
                "Checks agents run",
                Set::Checks(file.checks(CHECKS)),
            ),
            Row::new(
                Id::AgentList,
                "List agents' checks with",
                command(CHECKS_FROM, "list"),
            ),
            Row::new(
                Id::AgentRun,
                "Run agents' checks with",
                command(CHECKS_FROM, "run"),
            ),
        ]);
        self.shared = Some(shared);
        Ok(())
    }

    /// The newest commit of the shared branch, and its landfall.toml, empty when it has none, from a copy that borrows what the owner's clone holds and writes nothing there.
    fn newest(&self, shared: &Shared) -> Result<(landfall_git::Git, CommitId, String), String> {
        let at = &self.copy.0;
        let failed = |e: String| {
            format!(
                "Could not read landfall.toml on {} from {} ({}); check this machine's network and git sign-in.",
                shared.branch,
                shared.remote,
                landfall_door::remote::plain(&e)
            )
        };
        if !at.join("HEAD").is_file() {
            std::fs::create_dir_all(&self.own).map_err(|e| failed(e.to_string()))?;
            let to = at.to_string_lossy();
            git(
                self.place.folder(),
                &["clone", "--bare", "--shared", "--quiet", ".", &to],
                None,
            )
            .map_err(failed)?;
        }
        let branch = format!("+refs/heads/{0}:refs/heads/{0}", shared.branch);
        git(
            at,
            &[
                "-c",
                "maintenance.auto=false",
                "-c",
                "gc.auto=0",
                "fetch",
                "--quiet",
                "--no-tags",
                &shared.url,
                &branch,
            ],
            self.ssh().as_deref(),
        )
        .map_err(failed)?;
        let copy = landfall_git::Git::open(at, &shared.branch).map_err(|fault| failed(fault.0))?;
        let tip = copy.tip().map_err(|fault| failed(fault.0))?;
        let file = copy
            .read(&tip, landfall_checks::SETTINGS)
            .map_err(|fault| failed(fault.0))?
            .unwrap_or_default();
        landfall_checks::check_settings(&file).map_err(|fault| fault.0)?;
        Ok((copy, tip, String::from_utf8_lossy(&file).into_owned()))
    }

    /// Does what may ask the owner something, such as git signing in, on the terminal's own screen, and then comes back to this one.
    fn away<T>(&mut self, doing: &str, act: impl FnOnce(&mut Self) -> T) -> T {
        let had = self.keys.take().is_some();
        println!("{doing}");
        let done = act(self);
        if had {
            match Keys::take() {
                Ok(keys) => self.keys = Some(keys),
                Err(_) => self.gone = true,
            }
        }
        done
    }

    fn pressed(&mut self) -> Key {
        let key = self.keys.as_mut().map_or(Key::Gone, Keys::next);
        match key {
            Key::Nothing => self.ask(),
            Key::Gone => self.gone = true,
            _ => {}
        }
        key
    }

    /// The rows the owner sees: how many helpers says nothing where nothing is fixed.
    fn seen(&self) -> Vec<usize> {
        let fix = self.on(Id::Fix);
        (0..self.rows.len())
            .filter(|at| fix || self.rows[*at].id != Id::Helpers)
            .collect()
    }

    fn rows(&mut self) {
        while !self.gone {
            self.draw(
                None,
                "Up/Down move   Space tick   Enter edit   S save   Esc leave",
            );
            let key = self.pressed();
            // What was said last is said again once the screen is left.
            if !matches!(key, Key::Nothing | Key::Esc) {
                self.said.clear();
            }
            let seen = self.seen();
            let at = seen.iter().position(|row| *row == self.at).unwrap_or(0);
            match key {
                Key::Up => self.at = seen[at.saturating_sub(1)],
                Key::Down => self.at = seen[(at + 1).min(seen.len() - 1)],
                Key::Home => self.at = seen[0],
                Key::End => self.at = seen[seen.len() - 1],
                Key::Char(' ') => self.tick(),
                Key::Enter => self.enter(),
                Key::Char('s' | 'S') => self.save(),
                Key::Esc if !self.rows.iter().any(Row::changed) || self.leaves() => return,
                _ => {}
            }
        }
    }

    fn leaves(&mut self) -> bool {
        while !self.gone {
            self.draw(None, "Leave without saving? Y or N");
            match self.pressed() {
                Key::Char('y' | 'Y') => return true,
                Key::Char('n' | 'N') | Key::Esc => return false,
                _ => {}
            }
        }
        true
    }

    fn tick(&mut self) {
        if let Set::On(on) = &mut self.rows[self.at].now {
            *on = !*on;
        }
    }

    fn enter(&mut self) {
        let row = self.at;
        match self.rows[row].now.clone() {
            Set::On(_) => self.tick(),
            Set::Checks(_) => self.checks(row),
            Set::Text(text) => {
                let id = self.rows[row].id;
                let help = "Enter keep   Esc put back";
                let draw = |screen: &Self, edit: &Edit| screen.draw(Some(edit), help);
                if let Some(text) =
                    self.edit(&text, &draw, &mut |screen, text| screen.allowed(id, text))
                {
                    self.rows[row].now = Set::Text(text);
                }
            }
        }
    }

    /// Lets the owner type over `text`, and hands back what `take` makes of it, or None when the owner went back. What `take` refuses is said, and stays to be mended.
    fn edit(
        &mut self,
        text: &str,
        draw: &dyn Fn(&Self, &Edit),
        take: &mut dyn FnMut(&mut Self, &str) -> Result<String, String>,
    ) -> Option<String> {
        // A command of several lines is more than one row can show, so the owner's own editor has it.
        if text.trim_end().contains('\n') {
            let typed = self.away("Opening your editor...", |screen| screen.in_editor(text));
            return match typed {
                Ok(text) => take(self, &text),
                Err(sentence) => Err(sentence),
            }
            .map_err(|sentence| self.said = vec![sentence])
            .ok();
        }
        let text: Vec<char> = text.chars().collect();
        let mut edit = Edit {
            at: text.len(),
            text,
        };
        while !self.gone {
            draw(self, &edit);
            let key = self.pressed();
            if !matches!(key, Key::Nothing) {
                self.said.clear();
            }
            match key {
                Key::Esc => return None,
                Key::Enter | Key::Up | Key::Down => {
                    let typed: String = edit.text.iter().collect();
                    match take(self, &typed) {
                        Ok(taken) => return Some(taken),
                        Err(sentence) => self.said = vec![sentence],
                    }
                }
                Key::Left => edit.at = edit.at.saturating_sub(1),
                Key::Right => edit.at = (edit.at + 1).min(edit.text.len()),
                Key::Home => edit.at = 0,
                Key::End => edit.at = edit.text.len(),
                Key::Backspace if edit.at > 0 => {
                    edit.at -= 1;
                    edit.text.remove(edit.at);
                }
                Key::Delete if edit.at < edit.text.len() => {
                    edit.text.remove(edit.at);
                }
                Key::Char(letter) => edit.insert([letter]),
                Key::Pasted(text) => edit.insert(text.trim_end_matches('\n').chars()),
                _ => {}
            }
        }
        None
    }

    fn in_editor(&self, text: &str) -> Result<String, String> {
        let file = self.own.join(format!("config-{}.sh", std::process::id()));
        let _gone = Scratch(file.clone());
        let failed = |e: String| format!("Could not change the command in your editor ({e}).");
        let editor = git(self.place.folder(), &["var", "GIT_EDITOR"], None).map_err(failed)?;
        std::fs::write(&file, text).map_err(|e| failed(e.to_string()))?;
        let ended = Command::new("sh")
            .args(["-c", &format!("{editor} \"$@\""), &editor])
            .arg(&file)
            .status()
            .map_err(|e| failed(e.to_string()));
        let typed = std::fs::read_to_string(&file).map_err(|e| failed(e.to_string()));
        let _ = std::fs::remove_file(&file);
        if !ended?.success() {
            return Err(failed(format!("{editor} did not end well")));
        }
        let typed = typed?;
        // An editor ends the last line, which the command need not.
        Ok(match typed.strip_suffix('\n') {
            Some(whole) if !text.ends_with('\n') => whole.to_string(),
            _ => typed,
        })
    }

    /// `text` as the setting `id` takes it, or the sentence for why it does not, which for the server's own is the one `start` gives.
    fn allowed(&mut self, id: Id, text: &str) -> Result<String, String> {
        let place = self.place;
        let typed = text.trim().to_string();
        let or = |default: String| {
            if typed.is_empty() {
                default
            } else {
                typed.clone()
            }
        };
        let path = |typed: &str| match typed.strip_prefix("~/").zip(std::env::home_dir()) {
            Some((rest, home)) => home.join(rest),
            None => place.folder().join(typed),
        };
        let number = |least: usize, default: String| {
            let number = or(default);
            match number.parse::<usize>() {
                Ok(number) if number >= least => Ok(number.to_string()),
                _ if least == 0 => Err("This should be a whole number, 0 or above.".to_string()),
                _ => Err("This should be a whole number above 0.".to_string()),
            }
        };
        match id {
            Id::Branch if typed.is_empty() => {
                Err("--branch takes a value after it; give it one, then try again.".to_string())
            }
            Id::Branch => {
                let remote = self.typed(Id::Remote).to_string();
                let url = crate::remote_url(place, &remote)?;
                let ssh = self.ssh();
                self.away(&format!("Looking for {typed} on {remote}..."), |_| {
                    crate::branch_at(place, &url, &remote, &typed, ssh.as_deref())
                })?;
                Ok(typed)
            }
            Id::Remote => {
                let remote = or(crate::ORIGIN.to_string());
                crate::remote_url(place, &remote)?;
                Ok(remote)
            }
            Id::Every => {
                let time = or(every());
                crate::check_every(&time)?;
                Ok(time)
            }
            Id::Limit => {
                let time = or(limit());
                crate::time("--agent-limit", &time)?;
                Ok(time)
            }
            Id::Key if typed.is_empty() => Ok(typed),
            Id::Key => {
                let key = crate::ssh_key(&path(&typed).display().to_string())?;
                let remote = self.typed(Id::Remote);
                crate::used_by(&key, remote, &crate::remote_url(place, remote)?)?;
                Ok(key.display().to_string())
            }
            Id::Data => {
                let data = if typed.is_empty() {
                    place.own()
                } else {
                    path(&typed)
                };
                may_write(&data).map_err(|e| {
                    format!(
                        "Could not make the data folder {} ({e}); give --data a folder Landfall may write.",
                        data.display()
                    )
                })?;
                let options = Options {
                    data: Some(data.display().to_string()),
                    ..Options::default()
                };
                match crate::config::text(id, &options, place) {
                    Set::Text(text) => Ok(text),
                    _ => Ok(typed),
                }
            }
            Id::Runners => number(1, landfall_merge::RUNNERS.to_string()),
            Id::Together => number(1, landfall_merge::TOGETHER.to_string()),
            Id::Helpers => number(0, HELPERS.to_string()),
            _ if typed.is_empty() => Ok(typed),
            _ => Ok(text.to_string()),
        }
    }

    /// The screen of one setting that holds checks, each a name and a command, or commands alone.
    fn checks(&mut self, row: usize) {
        let mut at = 0;
        let unnamed = self.rows[row].id == Id::MayRun;
        while !self.gone {
            let Set::Checks(checks) = self.rows[row].now.clone() else {
                return;
            };
            at = at.min(checks.len().saturating_sub(1));
            self.draw_checks(
                row,
                at,
                None,
                "Up/Down move   Enter edit   A add   D delete   Esc back",
            );
            let key = self.pressed();
            if !matches!(key, Key::Nothing) {
                self.said.clear();
            }
            let mut next = checks.clone();
            match key {
                Key::Up => at = at.saturating_sub(1),
                Key::Down => at += 1,
                Key::Enter if !checks.is_empty() => {
                    if let Some(command) = self.command(row, at, &checks[at].1) {
                        next[at].1 = command;
                    }
                }
                Key::Char('d' | 'D') if !checks.is_empty() => {
                    next.remove(at);
                }
                Key::Char('a' | 'A') => {
                    at = checks.len();
                    let draw = |screen: &Self, edit: &Edit| {
                        screen.draw_checks(
                            row,
                            at,
                            Some((edit, true)),
                            "Name of the check   Enter next   Esc put back",
                        );
                    };
                    let name = if unnamed {
                        Some(String::new())
                    } else {
                        self.edit("", &draw, &mut |_, name| {
                            let name = name.trim();
                            if name.is_empty() {
                                return Err("A check needs a name.".to_string());
                            }
                            if checks.iter().any(|(other, _)| other == name) {
                                return Err(format!("There is a check named {name} already."));
                            }
                            Ok(name.to_string())
                        })
                    };
                    if let Some(name) = name {
                        next.push((name, String::new()));
                        self.rows[row].now = Set::Checks(next.clone());
                        match self.command(row, at, "") {
                            Some(command) => next[at].1 = command,
                            None => next = checks,
                        }
                    }
                }
                Key::Esc => return,
                _ => {}
            }
            self.rows[row].now = Set::Checks(next);
        }
    }

    /// Lets the owner type the command of the check at `at`.
    fn command(&mut self, row: usize, at: usize, command: &str) -> Option<String> {
        let (hint, empty) = if self.rows[row].id == Id::MayRun {
            (
                "Type the command   Enter keep   Esc put back",
                "This needs a command; D deletes it.",
            )
        } else {
            (
                "Command of the check   Enter keep   Esc put back",
                "A check needs a command; D deletes it.",
            )
        };
        let draw = |screen: &Self, edit: &Edit| {
            screen.draw_checks(row, at, Some((edit, false)), hint);
        };
        self.edit(command, &draw, &mut |_, command| {
            if command.trim().is_empty() {
                return Err(empty.to_string());
            }
            Ok(command.to_string())
        })
    }

    /// Saves what changed, the server's half in its file and the repository's on the shared branch, and says what became of each.
    fn save(&mut self) {
        if !self.rows.iter().any(Row::changed) {
            self.said = vec!["Nothing has changed.".to_string()];
            return;
        }
        self.said = self.away("Saving...", |screen| {
            let mut said = vec![];
            match screen.save_server() {
                Ok(more) => said.extend(more),
                Err(sentence) => return vec![format!("Not saved: {sentence}")],
            }
            said.extend(screen.save_repository());
            screen.ask();
            said
        });
    }

    fn save_server(&mut self) -> Result<Vec<String>, String> {
        let place = self.place;
        let changed = |row: &&Row| row.of_server() && row.changed();
        let ids: Vec<Id> = self.rows.iter().filter(changed).map(|row| row.id).collect();
        let stay_up = ids.contains(&Id::StayUp);
        let mut said = vec![];
        if ids.iter().any(|id| *id != Id::StayUp) {
            // Each alone was allowed, but they must also go together.
            let remote = self.typed(Id::Remote);
            let url = crate::remote_url(place, remote)?;
            let key = self.typed(Id::Key);
            if !key.is_empty() {
                crate::used_by(Path::new(key), remote, &url)?;
            }
            let branch = self.typed(Id::Branch);
            if ids.contains(&Id::Remote) && (self.keeps_branch() || ids.contains(&Id::Branch)) {
                crate::branch_at(place, &url, remote, branch, self.ssh().as_deref())?;
            }
            // Read again, since a start may have saved others while the screen was open.
            let mut options = Options::read(&self.own)?.unwrap_or_default();
            for id in &ids {
                let typed = self.typed(*id).to_string();
                let unless =
                    |default: String| Some(typed.clone()).filter(|typed| *typed != default);
                match id {
                    Id::Branch => {
                        options.branch = Some(typed);
                        options.branch_from_setup = false;
                    }
                    Id::Remote => {
                        options.remote = Some(typed);
                        // What the server found on the remote before says nothing of this one.
                        if options.branch_from_setup {
                            options.branch = None;
                            options.branch_from_setup = false;
                        }
                    }
                    Id::Every => options.check_github_every = unless(every()),
                    Id::Limit => options.agent_limit = unless(limit()),
                    Id::Key => options.ssh_key = unless(String::new()),
                    Id::Data => {
                        let data = place.folder().join(typed);
                        let data = std::path::absolute(&data).unwrap_or(data);
                        options.data = Some(data.display().to_string());
                    }
                    Id::MayRun => {
                        if let Some(Set::Checks(commands)) = self.row(*id).map(|row| &row.now) {
                            options.fixing_agent_may_run = commands
                                .iter()
                                .map(|(_, command)| command.clone())
                                .collect();
                        }
                    }
                    Id::Unsandboxed => {
                        options.agents_run_tests_without_sandbox = self.on(Id::Unsandboxed);
                    }
                    _ => {}
                }
            }
            options.plain(&self.own).keep(&self.own)?;
            self.chosen = self.keeps_branch() || ids.contains(&Id::Branch);
            self.from_setup &= !ids.contains(&Id::Branch) && !ids.contains(&Id::Remote);
            said.push(
                match (stay_up, self.serving()) {
                    (true, _) => "Saved.",
                    (_, true) => "Saved. The server uses this once it is idle, within 10 minutes.",
                    (_, false) => "Saved. The server uses this when it starts.",
                }
                .to_string(),
            );
        }
        for row in &mut self.rows {
            if row.of_server() && row.id != Id::StayUp {
                row.saved = row.now.clone();
            }
        }
        if stay_up {
            // The commands themselves, so the screen does and says what they do.
            let args: &[&str] = if self.on(Id::StayUp) {
                &["start", "--stay-up"]
            } else {
                &["stop"]
            };
            said.extend(self.owner(args));
            let up = stay_up::is_set_up(place.folder());
            for row in &mut self.rows {
                if row.id == Id::StayUp {
                    *row = Row::new(row.id, row.name, Set::On(up));
                }
            }
        }
        Ok(said)
    }

    /// Runs one of the owner's other commands for this clone, and hands back what it said.
    fn owner(&self, args: &[&str]) -> Vec<String> {
        let Some(program) = crate::update::program() else {
            return vec![
                "Could not tell where landfall-server is; run it by its full path.".into(),
            ];
        };
        match Command::new(program)
            .args(args)
            .arg("--repo")
            .arg(self.place.folder())
            .stdin(Stdio::null())
            .output()
        {
            Ok(out) => [out.stderr, out.stdout]
                .iter()
                .flat_map(|said| {
                    let said = String::from_utf8_lossy(said);
                    said.lines().map(str::to_string).collect::<Vec<_>>()
                })
                .collect(),
            Err(e) => vec![format!("Could not run landfall-server {} ({e}).", args[0])],
        }
    }

    /// What of the repository's half changed, one setting at a time.
    fn changes(&self) -> Vec<Change> {
        let mut changes = vec![];
        let mut change = |table, name: &str, to| {
            changes.push(Change {
                table,
                name: name.to_string(),
                to,
            });
        };
        let to = |text: &str| {
            if text.is_empty() {
                To::Gone
            } else {
                To::Command(text.to_string())
            }
        };
        let ours = |row: &&Row| row.changed() && !row.of_server();
        for row in self.rows.iter().filter(ours) {
            match (row.id, &row.saved, &row.now) {
                (Id::Runners | Id::Together, _, Set::Text(text)) => {
                    let name = if row.id == Id::Runners {
                        "runners"
                    } else {
                        "together"
                    };
                    change(AFTER, name, To::Number(text.parse().unwrap_or(1)));
                }
                (Id::Fix, _, Set::On(false)) => change(AFTER, "helpers", To::Gone),
                // The number below the tick says the rest.
                (Id::Fix | Id::Helpers, ..) if self.on(Id::Fix) => {
                    let most = self.typed(Id::Helpers).parse().unwrap_or(0);
                    change(AFTER, "helpers", To::Number(most));
                }
                (Id::List, _, Set::Text(text)) => change(AFTER, "list", to(text)),
                (Id::Run, _, Set::Text(text)) => change(AFTER, "run", to(text)),
                (Id::AgentList, _, Set::Text(text)) => change(CHECKS_FROM, "list", to(text)),
                (Id::AgentRun, _, Set::Text(text)) => change(CHECKS_FROM, "run", to(text)),
                (_, Set::Checks(saved), Set::Checks(now)) => {
                    let table = if row.id == Id::AfterChecks {
                        AFTER_CHECKS
                    } else {
                        CHECKS
                    };
                    for (name, _) in saved {
                        if now.iter().all(|(other, _)| other != name) {
                            change(table, name, To::Gone);
                        }
                    }
                    for check in now.iter().filter(|check| !saved.contains(check)) {
                        change(table, &check.0, To::Command(check.1.clone()));
                    }
                }
                _ => {}
            }
        }
        changes
    }

    fn save_repository(&mut self) -> Option<String> {
        let changes = self.changes();
        let old = self
            .shared
            .as_ref()
            .map(|shared| (shared.remote.clone(), shared.branch.clone()));
        let shown = (
            self.typed(Id::Remote).to_string(),
            self.typed(Id::Branch).to_string(),
        );
        if changes.is_empty() {
            // Read again when the remote or the branch is another now, or when nothing could be read, since a key or a remote saved just now may be what was wrong.
            if old.as_ref() != Some(&shown) {
                self.shared = None;
                self.load();
            }
            return None;
        }
        let on = |branch: &str| format!("could not land landfall.toml on {branch}");
        // Landed where the server lands from now on, which may be another branch than the one it was read from.
        let shared = if old.as_ref() == Some(&shown) {
            self.shared.take()
        } else {
            match self.shared() {
                Ok(shared) => Some(shared),
                Err(why) => return Some(format!("Not saved: {}: {why}", on(&shown.1))),
            }
        }?;
        let landed = self.land(&shared, &changes);
        let branch = shared.branch.clone();
        if let Err(why) = landed {
            self.shared = Some(shared);
            return Some(format!("Not saved: {}: {why}", on(&branch)));
        }
        // Shown as it is on the shared branch now, with what others changed.
        self.shared = None;
        self.load();
        Some(format!("Saved and landed on {branch}."))
    }

    /// Puts `changes` on the shared branch, on top of whatever others put there meanwhile.
    fn land(&self, shared: &Shared, changes: &[Change]) -> Result<(), String> {
        let ssh = self.ssh();
        let config = |name| {
            git(self.place.folder(), &["config", name], None)
                .ok()
                .filter(|set| !set.is_empty())
        };
        let who = config("user.name").zip(config("user.email"));
        let mut names: Vec<&str> = changes.iter().map(|change| change.name.as_str()).collect();
        names.dedup();
        let message = format!(
            "Change {} in landfall.toml\n\nSaved on the screen of landfall-server config.\n",
            names.join(", ")
        );
        for _ in 0..TRIES {
            let (copy, tip, old) = self.newest(shared)?;
            let new = toml_file::changed(&old, changes)?;
            if new == old {
                return Ok(());
            }
            let commit = copy
                .change_file(
                    &tip,
                    landfall_checks::SETTINGS,
                    new.as_bytes(),
                    &message,
                    who.as_ref()
                        .map(|(name, email)| (name.as_str(), email.as_str())),
                )
                .map_err(|fault| fault.0)?;
            // Not forced, so the remote takes it only on top of what it has.
            let to = format!("{}:refs/heads/{}", commit.0, shared.branch);
            let pushed = git(&self.copy.0, &["push", &shared.url, &to], ssh.as_deref());
            let Err(why) = pushed else {
                return Ok(());
            };
            let why = landfall_door::remote::plain(&why);
            let Ok((copy, now, _)) = self.newest(shared) else {
                return Err(why);
            };
            // It may have arrived though the answer did not.
            if copy.holds(&now, &commit).unwrap_or(false) {
                return Ok(());
            }
            if now == tip {
                return Err(why);
            }
        }
        Err("others kept changing the branch; save again.".to_string())
    }

    fn head(&self) -> Vec<Line> {
        vec![
            vec![
                (Color::Bold, format!("{:<33}", "landfall-server config")),
                (Color::Plain, self.title.clone()),
            ],
            vec![],
        ]
    }

    fn draw(&self, edit: Option<&Edit>, help: &str) {
        let (columns, _) = watch::size();
        let mut lines = self.head();
        lines.push(vec![(Color::Bold, "THIS SERVER".to_string())]);
        let (mut chosen, mut cursor) = (0, None);
        for at in self.seen() {
            let row = &self.rows[at];
            if row.id == Id::Runners {
                lines.extend(repository_heading());
            }
            let here = at == self.at;
            if here {
                chosen = lines.len();
            }
            let mut line = vec![name(row.name, &row.now, here)];
            match &row.now {
                Set::On(_) => {}
                Set::Text(_) if here && edit.is_some() => {
                    let wide = columns.saturating_sub(NAMES + 3);
                    let (shown, at) = edit.map(|edit| edit.shown(wide)).unwrap_or_default();
                    line.push((Color::Plain, shown));
                    cursor = Some(NAMES + 2 + at);
                }
                Set::Text(text) if text.is_empty() => {
                    line.push((Color::Dim, row.unset().to_string()));
                }
                Set::Text(text) => line.push((Color::Plain, one_line(text))),
                Set::Checks(checks) => {
                    let names = if checks.is_empty() {
                        row.unset().to_string()
                    } else {
                        listed(checks)
                    };
                    line.push((Color::Plain, format!("{names:<20} ")));
                    line.push((Color::Dim, "Enter to edit".to_string()));
                }
            }
            line.extend(self.still(row));
            lines.push(line);
        }
        if let Some(fault) = &self.fault {
            lines.extend(repository_heading());
            for line in wrapped(fault, columns.saturating_sub(2)) {
                lines.push(vec![(Color::Yellow, format!("  {line}"))]);
            }
            lines.push(vec![(
                Color::Dim,
                "  These settings cannot be changed here until that is put right.".to_string(),
            )]);
        }
        self.show(lines, chosen, cursor, help);
    }

    /// What the running server still does in place of a setting saved since it started.
    fn still(&self, row: &Row) -> Option<(Color, String)> {
        let running = self.running.as_ref()?;
        if !row.of_server() || row.id == Id::StayUp {
            return None;
        }
        let old = match text(row.id, running, self.place) {
            old if old == row.saved => return None,
            Set::Text(old) if old.is_empty() => "not set".to_string(),
            Set::Text(old) => old,
            Set::On(true) => "on".to_string(),
            Set::Checks(old) if old.is_empty() => row.unset().to_string(),
            Set::Checks(old) => listed(&old),
            _ => "off".to_string(),
        };
        Some((
            Color::Yellow,
            format!("   ({old} until the server is idle)"),
        ))
    }

    /// Draws the checks of `row`, the one at `at` chosen, with its name or its command being typed.
    fn draw_checks(&self, row: usize, at: usize, edit: Option<(&Edit, bool)>, help: &str) {
        let (columns, _) = watch::size();
        let mut lines = self.head();
        lines.push(vec![(Color::Bold, self.rows[row].name.to_uppercase())]);
        let Set::Checks(checks) = &self.rows[row].now else {
            return;
        };
        let (mut chosen, mut cursor) = (0, None);
        let new = checks.len();
        // A command with no name starts where a name would.
        let unnamed = self.rows[row].id == Id::MayRun;
        let start = |text: &str, here: bool| {
            let (color, name) = name(text, &Set::Text(String::new()), here);
            let wide = if unnamed { 2 } else { name.len() };
            (color, name.chars().take(wide).collect::<String>())
        };
        let before = if unnamed { 0 } else { NAMES };
        for (here, check) in checks
            .iter()
            .map(|(name, command)| (name.as_str(), command.as_str()))
            .chain((at == new && edit.is_some()).then_some(("", "")))
            .enumerate()
        {
            let typing = edit.filter(|_| here == at);
            if here == at {
                chosen = lines.len();
            }
            lines.push(match typing {
                Some((edit, true)) => {
                    let (shown, at) = edit.shown(columns.saturating_sub(3));
                    cursor = Some(2 + at);
                    vec![(Color::Bold, format!("> {shown}"))]
                }
                Some((edit, false)) => {
                    let (shown, at) = edit.shown(columns.saturating_sub(before + 3));
                    cursor = Some(before + 2 + at);
                    vec![start(check.0, true), (Color::Plain, shown)]
                }
                None => vec![
                    start(check.0, here == at),
                    (Color::Plain, one_line(check.1)),
                ],
            });
        }
        if checks.is_empty() && edit.is_none() {
            lines.push(vec![(Color::Dim, "  none".to_string())]);
        }
        self.show(lines, chosen, cursor, help);
    }

    /// Draws `lines` with the one at `chosen` in sight, and what was said and `help` below them, the cursor on the chosen line at column `cursor`.
    fn show(&self, lines: Vec<Line>, chosen: usize, cursor: Option<usize>, help: &str) {
        let (columns, rows) = watch::size();
        let color = std::env::var_os("NO_COLOR").is_none_or(|set| set.is_empty());
        let mut below: Vec<Line> = vec![vec![]];
        for sentence in &self.said {
            for line in wrapped(sentence, columns) {
                below.push(vec![(Color::Yellow, line)]);
            }
        }
        if !self.said.is_empty() {
            below.push(vec![]);
        }
        below.push(vec![(Color::Bold, help.to_string())]);
        // The last row stays empty, since writing it would scroll the screen, and at least one setting is always seen.
        let room = rows.saturating_sub(below.len() + 1).max(1);
        let from = (chosen + 1).saturating_sub(room);
        let mut drawn = String::from("\x1b[?25l\x1b[H");
        for line in lines
            .iter()
            .skip(from)
            .take(room)
            .chain(&below)
            .take(rows.saturating_sub(1))
        {
            drawn.push_str(&watch::painted(line, columns, color));
            drawn.push_str("\x1b[K\n");
        }
        drawn.push_str("\x1b[J");
        if let Some(column) = cursor {
            drawn.push_str(&format!(
                "\x1b[{};{}H\x1b[?25h",
                chosen - from + 1,
                column + 1
            ));
        }
        say(&drawn);
    }
}

fn repository_heading() -> [Line; 2] {
    [
        vec![],
        vec![
            (Color::Bold, "THIS REPOSITORY".to_string()),
            (
                Color::Plain,
                "  (landfall.toml, shared by everyone)".to_string(),
            ),
        ],
    ]
}

/// How many columns `text` takes.
fn width(text: &[char]) -> usize {
    text.iter().map(|letter| watch::wide(*letter)).sum()
}

/// `text` in as many columns as the names of the settings have, cut when it is longer, since a check may have any name.
fn named(text: &str) -> String {
    let mut fits = String::new();
    let mut left = NAMES - 1;
    for letter in text.chars() {
        let Some(less) = left.checked_sub(watch::wide(letter)) else {
            break;
        };
        left = less;
        fits.push(letter);
    }
    format!("{fits}{}", " ".repeat(left + 1))
}

/// A setting's name as its row starts, with its box when it is on or off, and marked when it is the chosen one.
fn name(name: &str, set: &Set, here: bool) -> (Color, String) {
    let mark = if here { "> " } else { "  " };
    let color = if here { Color::Bold } else { Color::Plain };
    let text = match set {
        Set::On(true) => format!("{mark}[x] {name}"),
        Set::On(false) => format!("{mark}[ ] {name}"),
        _ => format!("{mark}{}", named(name)),
    };
    (color, text)
}

/// Checks as one row shows them: by their names, and those with none by their commands.
fn listed(checks: &[(String, String)]) -> String {
    let shown = checks.iter().map(|(name, command)| {
        if name.is_empty() {
            one_line(command)
        } else {
            name.clone()
        }
    });
    shown.collect::<Vec<_>>().join(", ")
}

/// A command as one row shows it: its first line that says something, and how many there are.
fn one_line(command: &str) -> String {
    let lines = command.trim_end().lines().count();
    let first = command
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    if lines > 1 {
        format!("({lines} lines) {first}")
    } else {
        first.to_string()
    }
}

/// `text` in lines of at most `wide` columns, broken between words.
fn wrapped(text: &str, wide: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let last = lines.last_mut().expect("there is always a line");
        if last.is_empty() {
            last.push_str(word);
        } else if width(&format!("{last} {word}").chars().collect::<Vec<_>>()) <= wide {
            last.push(' ');
            last.push_str(word);
        } else {
            lines.push(word.to_string());
        }
    }
    lines
}

/// Whether this user may make or write the folder `at`, found without making anything.
fn may_write(at: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let there = at
        .ancestors()
        .find(|folder| folder.exists())
        .unwrap_or(Path::new("/"));
    if !there.is_dir() {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    let there = std::ffi::CString::new(there.as_os_str().as_bytes())?;
    // SAFETY: the call only reads `there`, which outlives it.
    if unsafe { libc::access(there.as_ptr(), libc::W_OK) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}
