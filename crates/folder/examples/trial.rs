// The trial behind LAND-2's scenarios 3 and 4, run by hand on a real repository's own check.
//
//   trial trace <source> <commit> <root> <command...>
//       Runs the command in a served folder under strace, and lists every read the
//       system trace shows inside the folder that the folder's own notes miss.
//   trial time <source> <commit> <root> <plain checkout> <rounds> <command...>
//       Runs the command in a plain checkout and in a served folder, taking turns,
//       and prints how long each run took.

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args[1].as_str() {
        "trace" => trace::run(&args[2], &args[3], &args[4], &args[5..]),
        "time" => timing::run(
            &args[2],
            &args[3],
            &args[4],
            &args[5],
            args[6].parse().unwrap(),
            &args[7..],
        ),
        other => panic!("unknown trial {other}"),
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn serve(
    source: &str,
    commit: &str,
    root: &str,
) -> (
    landfall_folder::LinuxFolders,
    landfall_core::AgentName,
    String,
) {
    use landfall_core::{AgentFiles, AgentName, CommitId};
    let folders = landfall_folder::LinuxFolders::new(source, root);
    let agent = AgentName("trial".into());
    let folder = folders.give(&agent, &CommitId(commit.into())).unwrap().0;
    (folders, agent, folder)
}

#[cfg(target_os = "linux")]
mod timing {
    use landfall_core::AgentFiles;
    use std::process::Command;
    use std::time::Instant;

    pub fn run(
        source: &str,
        commit: &str,
        root: &str,
        plain: &str,
        rounds: usize,
        command: &[String],
    ) {
        let (folders, agent, _folder) = super::serve(source, commit, root);
        for round in 1..=rounds {
            let started = Instant::now();
            let status = Command::new(&command[0])
                .args(&command[1..])
                .current_dir(plain)
                .status()
                .unwrap();
            let plain_secs = started.elapsed().as_secs_f64();
            let started = Instant::now();
            let ran = folders
                .run(&agent, Command::new(&command[0]).args(&command[1..]))
                .unwrap();
            let served_secs = started.elapsed().as_secs_f64();
            println!(
                "round {round}: plain {plain_secs:.1}s ({status}), served {served_secs:.1}s ({}), served/plain {:.3}, read {} paths",
                ran.status,
                served_secs / plain_secs,
                ran.inputs.len()
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod trace {
    use landfall_core::AgentFiles;
    use std::collections::BTreeSet;
    use std::path::{Component, Path, PathBuf};
    use std::process::Command;

    pub fn run(source: &str, commit: &str, root: &str, command: &[String]) {
        let (folders, agent, folder) = super::serve(source, commit, root);
        let traces = Path::new(root).join("trace");
        std::fs::create_dir_all(&traces).unwrap();
        let mut strace = Command::new("strace");
        strace
            .args([
                "-f",
                "-ff",
                "-qq",
                "-y",
                "-s",
                "4096",
                "-e",
                "trace=%file,getdents64,getdents,fchdir",
            ])
            .arg("-o")
            .arg(traces.join("t"))
            .args(command);
        let ran = folders.run(&agent, &mut strace).unwrap();
        println!("status {}", ran.status);
        let seen = read_traces(&traces, Path::new(&folder));
        let there: BTreeSet<String> = ran
            .inputs
            .iter()
            .filter(|i| i.content.is_some())
            .map(|i| i.path.clone())
            .collect();
        let gone: BTreeSet<String> = ran
            .inputs
            .iter()
            .filter(|i| i.content.is_none())
            .map(|i| i.path.clone())
            .collect();
        let mut missed = Vec::new();
        for path in seen.opened.iter().chain(&seen.listed) {
            // A path the run made after finding it missing is kept as missing.
            if !there.contains(path) && !gone.contains(path) {
                missed.push(format!("read {path}"));
            }
        }
        for path in &seen.missing {
            // A missing folder hides everything under it, so the first missing name covers the rest.
            let covered = ancestors(path).any(|p| gone.contains(&p));
            if !covered {
                missed.push(format!("missing {path}"));
            }
        }
        println!(
            "trace shows {} opened, {} listed, {} missing inside the folder ({} paths it could not place, {} O_PATH opens that read nothing)",
            seen.opened.len(),
            seen.listed.len(),
            seen.missing.len(),
            seen.unplaced,
            seen.path_only
        );
        println!(
            "notes hold {} paths there and {} missing",
            there.len(),
            gone.len()
        );
        println!("missed: {}", missed.len());
        for line in &missed {
            println!("  {line}");
        }
    }

    fn ancestors(path: &str) -> impl Iterator<Item = String> + '_ {
        Path::new(path)
            .ancestors()
            .map(|p| p.to_string_lossy().into_owned())
    }

    #[derive(Default)]
    struct Seen {
        opened: BTreeSet<String>,
        listed: BTreeSet<String>,
        missing: BTreeSet<String>,
        unplaced: usize,
        path_only: usize,
    }

    /// Lexically cleans `path`, as the kernel would walk it, without following links.
    fn clean(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other),
            }
        }
        out
    }

    /// The quoted strings and the fd paths in angle brackets of one trace line, in order.
    fn first_quoted(text: &str) -> Option<String> {
        let start = text.find('"')? + 1;
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut i = start;
        while i < bytes.len() && bytes[i] != b'"' {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'x' if i + 3 < bytes.len() => {
                        let hex = std::str::from_utf8(&bytes[i + 2..i + 4]).ok()?;
                        out.push(u8::from_str_radix(hex, 16).ok()?);
                        i += 2;
                    }
                    other => out.push(other),
                }
                i += 2;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    fn angle(text: &str) -> Option<&str> {
        let start = text.find('<')? + 1;
        let end = start + text[start..].find('>')?;
        Some(&text[start..end])
    }

    fn read_traces(dir: &Path, folder: &Path) -> Seen {
        let mut seen = Seen::default();
        let inside = |p: &Path| -> Option<String> {
            p.strip_prefix(folder)
                .ok()
                .map(|r| r.to_string_lossy().into_owned())
        };
        for file in std::fs::read_dir(dir).unwrap() {
            let text = std::fs::read(file.unwrap().path()).unwrap();
            let text = String::from_utf8_lossy(&text);
            let lines: Vec<&str> = text.lines().collect();
            // Where this process stood at each line, read from the trace's own AT_FDCWD notes.
            let mut cwd: Option<PathBuf> = lines.iter().find_map(|l| {
                l.find("AT_FDCWD<")
                    .map(|i| PathBuf::from(angle(&l[i..]).unwrap_or("")))
            });
            for line in lines {
                let Some(open) = line.find('(') else { continue };
                let name = &line[..open];
                let args = &line[open + 1..];
                let Some(eq) = line.rfind(") = ") else {
                    continue;
                };
                let result = &line[eq + 4..];
                if let Some(i) = args.find("AT_FDCWD<") {
                    cwd = angle(&args[i..]).map(PathBuf::from);
                }
                let ok = !result.starts_with('-');
                let enoent = result.starts_with("-1 ENOENT");
                // The directory a relative path starts from: the first fd argument, or the working directory.
                let base: Option<PathBuf> = if args.starts_with("AT_FDCWD")
                    || !args.starts_with(|c: char| c.is_ascii_digit())
                {
                    cwd.clone()
                } else {
                    angle(args).map(PathBuf::from)
                };
                let target = first_quoted(args).and_then(|p| {
                    if p.starts_with('/') {
                        Some(clean(Path::new(&p)))
                    } else {
                        base.as_ref().map(|b| clean(&b.join(&p)))
                    }
                });
                match name {
                    "getdents64" | "getdents" => {
                        if let Some(p) = angle(args).and_then(|d| inside(Path::new(d))) {
                            seen.listed.insert(p);
                        }
                    }
                    "chdir" if ok => cwd = target.clone(),
                    "fchdir" if ok => cwd = angle(args).map(PathBuf::from),
                    "open" | "openat" | "openat2" | "creat" if ok => {
                        let path = angle(result).map(PathBuf::from).or(target.clone());
                        if let Some(p) = path.as_deref().and_then(inside) {
                            if args.contains("O_PATH") {
                                seen.path_only += 1;
                            } else {
                                seen.opened.insert(p);
                            }
                        }
                    }
                    "execve" | "execveat" | "readlink" | "readlinkat" if ok => {
                        if let Some(p) = target.as_deref().and_then(inside) {
                            seen.opened.insert(p);
                        }
                    }
                    _ => {}
                }
                if enoent {
                    match &target {
                        Some(t) => {
                            if let Some(p) = inside(t) {
                                seen.missing.insert(p);
                            }
                        }
                        None if first_quoted(args).is_some() => seen.unplaced += 1,
                        None => {}
                    }
                }
            }
        }
        seen
    }
}
