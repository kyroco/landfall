// An agent's folder on Linux, served from real git repositories in both formats (LAND-2).
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use landfall_core::{AgentFiles, AgentName, CommitId, FolderRun, kind};
use landfall_folder::LinuxFolders;
use pluck_rust::checks;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Agent",
            "-c",
            "user.email=agent@example.com",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn scratch() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "folder-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A repository in `format` whose first commit holds a text file, a program, a
/// link and a nested file, and whose second commit changes the text file.
fn repository(format: &str) -> (PathBuf, CommitId, PathBuf) {
    let place = scratch();
    let source = place.join("source");
    fs::create_dir_all(source.join("bin")).unwrap();
    fs::create_dir_all(source.join("nested/deep")).unwrap();
    git(
        &source,
        &[
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={format}"),
        ],
    );
    fs::write(source.join("a.txt"), "first\n").unwrap();
    fs::write(source.join("bin/run.sh"), "#!/bin/sh\ncat a.txt\n").unwrap();
    fs::set_permissions(source.join("bin/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("a.txt", source.join("link")).unwrap();
    fs::write(source.join("nested/deep/file.txt"), "deep\n").unwrap();
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "first"]);
    let first = CommitId(git(&source, &["rev-parse", "HEAD"]));
    fs::write(source.join("a.txt"), "second\n").unwrap();
    git(&source, &["commit", "-q", "-am", "second"]);
    (source, first, place.join("agents"))
}

fn serve(format: &str) -> (LinuxFolders, AgentName, PathBuf, CommitId) {
    let (source, first, root) = repository(format);
    let folders = LinuxFolders::new(source.to_string_lossy(), &root);
    let agent = AgentName("ada".into());
    let folder = PathBuf::from(folders.give(&agent, &first).unwrap().0);
    (folders, agent, folder, first)
}

fn every_file_reads_as_git_holds_it_and_git_works(format: &str) {
    let (folders, agent, folder, first) = serve(format);

    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "first\n");
    assert_eq!(
        fs::read_to_string(folder.join("nested/deep/file.txt")).unwrap(),
        "deep\n"
    );
    let program = fs::metadata(folder.join("bin/run.sh")).unwrap();
    assert_eq!(program.permissions().mode() & 0o111, 0o111);
    assert_eq!(
        fs::read_link(folder.join("link")).unwrap(),
        Path::new("a.txt")
    );
    assert_eq!(fs::read_to_string(folder.join("link")).unwrap(), "first\n");
    let ran = Command::new(folder.join("bin/run.sh"))
        .current_dir(&folder)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "first\n");

    // Git reads every file again from the folder, so any byte, mark or link that differs from the commit shows.
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), first.0);
    git(&folder, &["update-index", "--really-refresh"]);
    assert_eq!(git(&folder, &["status", "--porcelain"]), "");
    assert_eq!(folders.handed_in(&agent).unwrap(), first);
    // Content is named as git names it, so an unchanged path matches the commit's own ids.
    let id = |path: &str| folders.content(&agent, path).unwrap();
    for path in ["a.txt", "link", "bin/run.sh", "nested/deep/file.txt"] {
        let kind = if path == "link" { "link" } else { "file" };
        assert_eq!(
            id(path),
            Some(format!(
                "{kind}:{}",
                git(&folder, &["rev-parse", &format!("HEAD:{path}")])
            )),
            "{path}"
        );
    }
    let listing = |names: &str| {
        let mut out = Command::new("git")
            .arg("-C")
            .arg(&folder)
            .args(["hash-object", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut out.stdin.take().unwrap(), names.as_bytes()).unwrap();
        let id = String::from_utf8(out.wait_with_output().unwrap().stdout).unwrap();
        format!("folder:{}", id.trim())
    };
    assert_eq!(id(""), Some(listing("a.txt\nbin/\nlink\nnested/")));
    assert_eq!(id("nested"), Some(listing("deep/")));
    assert_eq!(id("nope"), None);

    fs::write(folder.join("a.txt"), "changed by the agent\n").unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(folder.join("a.txt"))
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"and more\n"))
        .unwrap();
    fs::write(folder.join("new.txt"), "new\n").unwrap();
    fs::remove_file(folder.join("nested/deep/file.txt")).unwrap();
    fs::create_dir(folder.join("made")).unwrap();
    fs::rename(folder.join("new.txt"), folder.join("made/moved.txt")).unwrap();
    fs::set_permissions(folder.join("a.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("made/moved.txt", folder.join("link2")).unwrap();
    // A second name that comes and goes must leave the first one working, as a local clone does to git's objects.
    fs::hard_link(folder.join("a.txt"), folder.join("hard.txt")).unwrap();
    fs::remove_file(folder.join("hard.txt")).unwrap();
    // A file still held open keeps working after its name is gone, as a temporary file does.
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(folder.join("held.txt"))
        .unwrap();
    fs::remove_file(folder.join("held.txt")).unwrap();
    held.set_len(3).unwrap();
    held.set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
    assert_eq!(held.metadata().unwrap().len(), 3);
    drop(held);
    git(&folder, &["clone", "-q", ".", "copy"]);
    fs::remove_dir_all(folder.join("copy")).unwrap();
    let changed = git(&folder, &["status", "--porcelain"]);
    assert!(
        changed.contains("a.txt")
            && changed.contains("made/")
            && changed.contains("nested/deep/file.txt"),
        "{changed}"
    );

    // LAND-147: git in the checkout, such as the helper's own `git status`, replaces .git/index
    // behind the folder. A folder or a file made next can take the inode it freed, and is itself.
    let checkout = folder.parent().unwrap().join(".landfall").join(&agent.0);
    let index = checkout.join(".git/index");
    // Git's format plays no part here, so the SHA-1 run alone checks it.
    let kinds: &[bool] = if format == "sha1" {
        &[true, false]
    } else {
        &[]
    };
    for &folder_first in kinds {
        let mut made = Vec::new();
        // Another test beside this one can take the freed inode first, so it is freed again.
        let reused = (0..20).find_map(|round| {
            let freed = fs::metadata(folder.join(".git/index")).unwrap().ino();
            fs::copy(&index, checkout.join(".git/index.new")).unwrap();
            fs::rename(checkout.join(".git/index.new"), &index).unwrap();
            (0..100).find_map(|n| {
                let name = folder.join(format!("made{round}-{n}"));
                if folder_first {
                    fs::create_dir(&name).unwrap();
                } else {
                    fs::write(&name, "mine\n").unwrap();
                }
                made.push(name.clone());
                (fs::metadata(&name).unwrap().ino() == freed).then_some(name)
            })
        });
        match &reused {
            Some(reused) if folder_first => {
                fs::write(reused.join("inside.txt"), "inside\n").unwrap()
            }
            Some(reused) => assert_eq!(fs::read_to_string(reused).unwrap(), "mine\n"),
            // A file system that never gives a freed inode to a new name, as btrfs and tmpfs, cannot meet this.
            None => eprintln!("no freed inode went to a new name here, so this case cannot happen"),
        }
        for made in &made {
            let _ = fs::remove_dir_all(made).or_else(|_| fs::remove_file(made));
        }
    }

    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "the agent's work"]);
    assert_eq!(git(&folder, &["status", "--porcelain"]), "");
    git(&folder, &["fsck", "--no-progress"]);
    let work = CommitId(git(&folder, &["rev-parse", "HEAD"]));
    assert_ne!(work, first);
    assert_eq!(folders.handed_in(&agent).unwrap(), work);
    assert_eq!(
        id("a.txt"),
        Some(format!(
            "file:{}",
            git(&folder, &["rev-parse", "HEAD:a.txt"])
        ))
    );
    assert_eq!(id("nested/deep/file.txt"), None);
    let tree = git(&folder, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(tree, "a.txt\nbin/run.sh\nlink\nlink2\nmade/moved.txt");
    assert_eq!(
        git(&folder, &["show", "HEAD:a.txt"]),
        "changed by the agent\nand more"
    );
    assert!(git(&folder, &["ls-tree", "HEAD", "a.txt"]).starts_with("100755"));
}

#[checks(<LinuxFolders as AgentFiles>::give, <LinuxFolders as AgentFiles>::content, <LinuxFolders as AgentFiles>::handed_in)]
#[test]
fn a_sha1_folder_reads_as_git_holds_it_and_git_works() {
    every_file_reads_as_git_holds_it_and_git_works("sha1");
}

#[checks(<LinuxFolders as AgentFiles>::give, <LinuxFolders as AgentFiles>::content, <LinuxFolders as AgentFiles>::handed_in)]
#[test]
fn a_sha256_folder_reads_as_git_holds_it_and_git_works() {
    every_file_reads_as_git_holds_it_and_git_works("sha256");
}

fn sh(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]);
    command
}

/// What a run read, each path with the id of its content, or `None` when it was not there.
fn read(ran: &FolderRun) -> BTreeMap<String, Option<String>> {
    ran.inputs
        .iter()
        .map(|input| (input.path.clone(), input.content.clone()))
        .collect()
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn a_run_holds_every_file_opened_folder_listed_and_path_missing() {
    let (folders, agent, folder, _) = serve("sha256");
    // A second name made before the run still names the file, so opening by the first reads it too (LAND-147).
    fs::hard_link(folder.join("a.txt"), folder.join("linked.txt")).unwrap();
    // The work is spread over processes the command starts, in more than one program.
    let ran = folders
        .run(
            &agent,
            &mut sh(
                "ln a.txt hard.txt; cat a.txt > /dev/null; ls nested > /dev/null; test -e nope; \
                     sh -c 'cat nested/deep/file.txt > /dev/null; ./bin/run.sh > /dev/null'; \
                     python3 -c 'import os; os.path.exists(\"gone/away\")'; exit 3",
            ),
        )
        .unwrap();
    assert_eq!(ran.status.code(), Some(3));
    let read = read(&ran);
    for path in ["a.txt", "nested/deep/file.txt", "bin/run.sh"] {
        assert_eq!(
            read.get(path),
            Some(&Some(format!(
                "file:{}",
                git(&folder, &["rev-parse", &format!("HEAD:{path}")])
            ))),
            "{path} in {read:?}"
        );
    }
    assert_eq!(read.get("linked.txt"), read.get("a.txt"), "{read:?}");
    assert!(matches!(read.get("nested"), Some(Some(_))), "{read:?}");
    assert_eq!(read.get("nope"), Some(&None), "{read:?}");
    assert_eq!(read.get("gone"), Some(&None), "{read:?}");
    assert!(!read.contains_key("link"), "{read:?}");
    // A name that is not text cannot be kept as an input, so the run says so instead of keeping a changed name.
    assert!(
        folders
            .run(&agent, &mut sh("test -e \"$(printf 'odd\\377')\""))
            .is_err()
    );
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn runs_at_the_same_time_each_hold_only_their_own_reads() {
    let (folders, agent, _folder, _) = serve("sha1");
    let (one, two) = std::thread::scope(|s| {
        let one = s.spawn(|| {
            folders
                .run(&agent, &mut sh("cat a.txt; sleep 1; cat a.txt"))
                .unwrap()
        });
        let two = s.spawn(|| {
            folders
                .run(&agent, &mut sh("cat link; sleep 1; ls bin"))
                .unwrap()
        });
        (read(&one.join().unwrap()), read(&two.join().unwrap()))
    });
    assert!(
        one.contains_key("a.txt") && !one.contains_key("link") && !one.contains_key("bin"),
        "{one:?}"
    );
    assert!(
        two.contains_key("link") && two.contains_key("bin"),
        "{two:?}"
    );
}

/// The names a run only looked at, each with the kind of what was there.
fn looked(ran: &FolderRun) -> BTreeMap<String, Option<String>> {
    ran.inputs
        .iter()
        .filter(|input| input.looked)
        .map(|input| {
            (
                input.path.clone(),
                input.content.as_deref().map(|c| kind(c).to_string()),
            )
        })
        .collect()
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn a_run_holds_each_name_it_looked_at_without_opening_with_its_kind() {
    let (folders, agent, folder, _) = serve("sha256");
    let script = "test -f a.txt; test -L link; test -e bin/run.sh/x; \
                  python3 -c 'import os; os.path.isfile(\"nested/deep/file.txt\")'; \
                  cat nested/deep/file.txt > /dev/null";
    // The second run looks at the same names, so the kernel must not have kept them from the first.
    for _ in 0..2 {
        let ran = folders.run(&agent, &mut sh(script)).unwrap();
        let looked = looked(&ran);
        let expected: BTreeMap<String, Option<String>> = [
            ("a.txt", "file"),
            ("link", "link"),
            ("bin", "folder"),
            // A path through a file is answered by the kernel, so the file on the way is what was looked at.
            ("bin/run.sh", "file"),
            ("nested", "folder"),
            ("nested/deep", "folder"),
        ]
        .into_iter()
        .map(|(path, kind)| (path.to_string(), Some(kind.to_string())))
        .collect();
        assert_eq!(looked, expected);
        // A file only looked at still carries its content id, since build tools judge their output by it.
        let a_txt = ran
            .inputs
            .iter()
            .find(|input| input.path == "a.txt")
            .unwrap();
        let id = git(&folder, &["rev-parse", "HEAD:a.txt"]);
        assert_eq!(a_txt.content, Some(format!("file:{id}")));
        // A name that was also opened keeps its opened input, whose content counts.
        let opened = ran
            .inputs
            .iter()
            .find(|input| input.path == "nested/deep/file.txt")
            .unwrap();
        assert!(
            !opened.looked
                && opened
                    .content
                    .as_deref()
                    .is_some_and(|c| c.starts_with("file:"))
        );
        assert!(!read(&ran).contains_key("bin/run.sh/x"), "{:?}", ran.inputs);
    }
}

fn a_run_holds_what_it_changed_as_it_was_when_the_run_started(format: &str) {
    let (folders, agent, folder, _) = serve(format);
    let head = |path: &str| {
        format!(
            "file:{}",
            git(&folder, &["rev-parse", &format!("HEAD:{path}")])
        )
    };
    let deep_listing = folders.content(&agent, "nested/deep").unwrap();
    // Rewritten in place, saved over through a renamed temporary file, deleted, and a folder listed then added to.
    let ran = folders
        .run(
            &agent,
            &mut sh(
                "ls nested/deep > /dev/null; cat a.txt > /dev/null; echo tidy > a.txt; \
                     cat nested/deep/file.txt > /dev/null; echo saved > nested/deep/.new; \
                     mv nested/deep/.new nested/deep/file.txt; \
                     cat bin/run.sh > /dev/null; rm bin/run.sh; echo out > nested/deep/report",
            ),
        )
        .unwrap();
    assert!(ran.status.success());
    let reads = read(&ran);
    for path in ["a.txt", "nested/deep/file.txt", "bin/run.sh"] {
        assert_eq!(
            reads.get(path),
            Some(&Some(head(path))),
            "{path} in {reads:?}"
        );
    }
    assert_eq!(reads.get("nested/deep"), Some(&deep_listing), "{reads:?}");
    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "tidy\n");

    // A change from outside the run, made after the run only looked at the file and before it opens it, is what the run reads.
    let signals = scratch();
    let (started, go) = (signals.join("started"), signals.join("go"));
    let script = format!(
        "test -f a.txt; touch {}; while [ ! -e {} ]; do sleep 0.05; done; cat a.txt > /dev/null",
        started.display(),
        go.display()
    );
    let ran = std::thread::scope(|s| {
        let run = s.spawn(|| folders.run(&agent, &mut sh(&script)).unwrap());
        while !started.exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        fs::write(folder.join("a.txt"), "edited\n").unwrap();
        fs::write(&go, "").unwrap();
        run.join().unwrap()
    });
    let edited = format!("file:{}", git(&folder, &["hash-object", "a.txt"]));
    assert_eq!(read(&ran).get("a.txt"), Some(&Some(edited)));
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn a_sha1_run_holds_what_it_changed_as_it_was_when_the_run_started() {
    a_run_holds_what_it_changed_as_it_was_when_the_run_started("sha1");
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn a_sha256_run_holds_what_it_changed_as_it_was_when_the_run_started() {
    a_run_holds_what_it_changed_as_it_was_when_the_run_started("sha256");
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn a_run_that_looks_at_a_pipe_or_a_socket_in_the_folder_ends() {
    let (folders, agent, _folder, _) = serve("sha1");
    folders
        .run(
            &agent,
            &mut sh("mkfifo pipe; python3 -c 'import socket; socket.socket(socket.AF_UNIX).bind(\"sock\")'"),
        )
        .unwrap();
    // Nothing ever writes to the pipe, so reading it to name its content would wait for ever.
    let folders: &'static LinuxFolders = Box::leak(Box::new(folders));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(folders.run(&agent, &mut sh("test -p pipe && test -S sock")));
    });
    let ran = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the run did not end")
        .unwrap();
    assert!(ran.status.success());
    let looked = looked(&ran);
    assert!(
        looked.contains_key("pipe") && looked.contains_key("sock"),
        "{looked:?}"
    );
}

#[checks(<LinuxFolders as AgentFiles>::give)]
#[test]
fn a_repository_with_submodules_is_refused_in_plain_words() {
    let (source, first, root) = repository("sha1");
    let other = git(&source, &["rev-parse", "HEAD"]);
    fs::write(
        source.join(".gitmodules"),
        "[submodule \"sub\"]\n\tpath = sub\n\turl = ../sub\n",
    )
    .unwrap();
    git(
        &source,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{other},sub"),
        ],
    );
    git(&source, &["add", ".gitmodules"]);
    git(&source, &["commit", "-q", "-m", "a submodule"]);
    let with = CommitId(git(&source, &["rev-parse", "HEAD"]));
    let folders = LinuxFolders::new(source.to_string_lossy(), &root);
    let agent = AgentName("ada".into());
    // The folder does not serve a submodule's files, so it says so instead of serving a folder git calls changed.
    let refused = folders.give(&agent, &with).unwrap_err();
    assert!(refused.0.contains("submodule"), "{}", refused.0);
    assert!(folders.give(&agent, &first).is_ok());
    // Removing the submodule leaves an empty .gitmodules behind, and that repository is served.
    fs::write(source.join(".gitmodules"), "").unwrap();
    git(&source, &["add", ".gitmodules"]);
    git(&source, &["rm", "-q", "--cached", "sub"]);
    git(&source, &["commit", "-q", "-am", "no submodule"]);
    let without = CommitId(git(&source, &["rev-parse", "HEAD"]));
    let folder = PathBuf::from(folders.give(&agent, &without).unwrap().0);
    assert_eq!(git(&folder, &["status", "--porcelain"]), "");
}

/// The id the git part gives a folder whose listing is `names`.
fn listing_id(folder: &Path, names: &str) -> String {
    let mut out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["hash-object", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut out.stdin.take().unwrap(), names.as_bytes()).unwrap();
    let id = String::from_utf8(out.wait_with_output().unwrap().stdout).unwrap();
    format!("folder:{}", id.trim())
}

fn a_run_leaves_out_what_git_ignores(format: &str) {
    let (folders, agent, folder, _) = serve(format);
    fs::write(folder.join(".gitignore"), "out/\nkept/\n*.log\n").unwrap();
    fs::write(folder.join("new.txt"), "not committed yet\n").unwrap();
    // Git still tracks a file it was told to add inside a folder its rules ignore.
    fs::create_dir(folder.join("kept")).unwrap();
    fs::write(folder.join("kept/held.txt"), "tracked\n").unwrap();
    git(&folder, &["add", "-f", "kept/held.txt"]);
    // Like a build tool, the check builds into a folder git ignores only when its output is older than the source.
    let script = "mkdir -p out; [ out/built -nt a.txt ] || cp a.txt out/built; cat out/built > /dev/null; \
                  echo done > run.log; cat new.txt > /dev/null; ls > /dev/null; ls kept > /dev/null";
    for run in ["cold", "warm"] {
        let ran = folders.run(&agent, &mut sh(script)).unwrap();
        assert!(ran.status.success());
        let read = read(&ran);
        // Scenario 1: no ignored path is an input, and the source the build looked at is.
        assert!(
            read.keys()
                .all(|path| path != "out" && !path.starts_with("out/") && !path.ends_with(".log")),
            "{run}: {read:?}"
        );
        assert!(read.contains_key("a.txt"), "{run}: {read:?}");
        // Scenario 4: a file git neither ignores nor tracks is still an input.
        assert!(
            matches!(read.get("new.txt"), Some(Some(_))),
            "{run}: {read:?}"
        );
        // A folder holding a file git tracks is not ignored, as in git.
        assert!(matches!(read.get("kept"), Some(Some(_))), "{run}: {read:?}");
        // The rules that left paths out are an input, so changing them makes the result not found.
        assert!(
            matches!(read.get(".gitignore"), Some(Some(_))),
            "{run}: {read:?}"
        );
        // A folder's listing leaves out the names git ignores, as a fresh folder or the merged commit would show it.
        assert_eq!(
            read.get(""),
            Some(&Some(listing_id(
                &folder,
                ".gitignore\na.txt\nbin/\nkept/\nlink\nnested/\nnew.txt"
            ))),
            "{run}"
        );
    }
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn a_sha1_run_leaves_out_what_git_ignores() {
    a_run_leaves_out_what_git_ignores("sha1");
}

#[checks(<LinuxFolders as AgentFiles>::run)]
#[test]
fn a_sha256_run_leaves_out_what_git_ignores() {
    a_run_leaves_out_what_git_ignores("sha256");
}
