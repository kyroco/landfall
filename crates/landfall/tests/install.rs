// A person installs Landfall with the one command the readme gives, from a
// released download, on a machine with no Rust and no git (LAND-16).

mod released;

use pluck_rust::unlabeled;
use std::path::Path;
use std::process::Command;

#[unlabeled(
    "checks install.sh, a shell script, and the usage text the programs print, which no library function holds"
)]
#[test]
fn the_install_command_installs_both_programs_from_a_release() {
    let place =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&place);
    let download = released::release(&place.join("release"));
    let home = place.join("home");
    std::fs::create_dir_all(&home).unwrap();
    // The person's own login settings, which bash stops reading once a .bash_profile exists.
    std::fs::write(home.join(".profile"), "export LANDFALL_MARK=kept\n").unwrap();
    let path = released::bare_path(&place.join("tools"), &[]);

    let out = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
        &[("SHELL", "/bin/bash")],
    );
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{said}");
    let version = env!("CARGO_PKG_VERSION");
    assert!(said.starts_with(&format!("landfall {version}\n")), "{said}");
    // No folder this user may write is on their PATH, yet a new terminal, login or not, finds the programs by name and keeps the person's own settings (LAND-35 S1).
    for start in ["-l", "-i"] {
        let server = Command::new("/bin/bash")
            .args([
                start,
                "-c",
                "echo \"$LANDFALL_MARK\"; landfall-server --version",
            ])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &path)
            .output()
            .unwrap();
        let expected = if start == "-l" { "kept\n" } else { "\n" };
        assert_eq!(
            String::from_utf8_lossy(&server.stdout),
            format!("{expected}landfall-server {version}\n"),
            "bash {start}"
        );
    }

    // LAND-43 S1 to S3: in a new terminal, a person types a server command at landfall, the server with no command, and a command that is not there.
    // The PATH a new terminal has, as the install wrote it.
    let terminal = std::env::join_paths(
        std::iter::once(home.join(".local/bin")).chain(std::env::split_paths(&path)),
    )
    .unwrap();
    let typed = |line: &str| {
        let out = Command::new("/bin/sh")
            .args(["-c", line])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &terminal)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{line}");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    let stop = typed("landfall stop");
    assert!(
        stop.lines().count() == 1 && stop.contains("landfall-server stop"),
        "{stop}"
    );
    let server = typed("landfall-server");
    assert!(server.lines().count() <= 10, "{server}");
    for command in ["start --stay-up", "start", "stop", "init"] {
        let line = format!("landfall-server {command} ");
        assert!(
            server
                .lines()
                .any(|said| said.trim_start().starts_with(&line)),
            "{server}"
        );
    }
    let bogus = typed("landfall bogus");
    assert!(
        bogus.lines().next().unwrap_or("").contains("\"bogus\""),
        "{bogus}"
    );
    for command in ["helper", "start", "check", "done", "state", "wait"] {
        let line = format!("landfall {command} ");
        assert!(
            bogus
                .lines()
                .any(|said| said.trim_start().starts_with(&line)),
            "{bogus}"
        );
    }

    // Run again over what it installed, as a person does to update, it still works.
    let again = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
        &[],
    );
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
}

#[unlabeled("checks install.sh, a shell script, and calls no Rust function")]
#[test]
fn a_machine_that_cannot_run_the_programs_is_told_so_and_keeps_what_it_had() {
    use sha2::{Digest, Sha256};
    let place = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("install-refused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&place);
    let release = place.join("release");
    let download = released::release(&release);
    // A server program this machine cannot run, listed in SHA256SUMS like any other.
    let file = if cfg!(target_os = "linux") {
        "landfall-server-linux-x86_64"
    } else {
        "landfall-server-mac-arm64"
    };
    let broken = b"\x7fELF not a program this machine can run".to_vec();
    std::fs::write(release.join(file), &broken).unwrap();
    let sum: String = Sha256::digest(&broken)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let sums = std::fs::read_to_string(release.join("SHA256SUMS")).unwrap();
    let sums: String = sums
        .lines()
        .map(|line| {
            if line.ends_with(&format!(" {file}")) {
                format!("{sum}  {file}\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    std::fs::write(release.join("SHA256SUMS"), sums).unwrap();
    let home = place.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let path = released::bare_path(&place.join("tools"), &[]);

    let out = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
        &[],
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.starts_with(&format!(
            "This machine cannot run {file}, so nothing was installed; "
        )),
        "{said}"
    );
    let left: Vec<_> = std::fs::read_dir(home.join(".local/bin"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[unlabeled("checks install.sh, a shell script, and calls no Rust function")]
#[test]
fn the_install_leaves_one_landfall_on_the_path() {
    // LAND-41 S1: an older Landfall first on PATH, and another in a second PATH folder, as a Mac had after the 0.1 install and a later one.
    let place = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("install-older-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&place);
    let download = released::release(&place.join("release"));
    let home = place.join("home");
    let first = home.join(".local/bin");
    let second = place.join("homebrew-bin");
    for folder in [&first, &second] {
        std::fs::create_dir_all(folder).unwrap();
        for program in ["landfall", "landfall-server"] {
            let old = folder.join(program);
            std::fs::write(&old, format!("#!/bin/sh\necho \"{program} 0.1.4\"\n")).unwrap();
            std::fs::set_permissions(&old, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
    }
    let tools = released::bare_path(&place.join("tools"), &[]);
    let path = std::env::join_paths([&first, &second, &tools]).unwrap();
    let path = Path::new(&path);

    let out = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        path,
        &download,
        &[],
    );
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains(&format!("in {}, in place of", first.display())),
        "{said}"
    );
    for program in ["landfall", "landfall-server"] {
        assert!(
            said.contains(&second.join(program).display().to_string()),
            "{said}"
        );
        assert!(!second.join(program).exists(), "{program} left behind");
    }

    // A new terminal, with the same PATH, runs the new version of both.
    let version = env!("CARGO_PKG_VERSION");
    let typed = Command::new("/bin/sh")
        .args(["-c", "landfall --version; landfall-server --version"])
        .env_clear()
        .env("HOME", &home)
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&typed.stdout),
        format!("landfall {version}\nlandfall-server {version}\n")
    );
}

#[unlabeled("checks install.sh, a shell script, and calls no Rust function")]
#[test]
fn land_155_s5_the_install_line_leaves_a_landfall_homebrew_installed_alone() {
    let place = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("install-homebrew-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&place);
    let download = released::release(&place.join("release"));
    let home = place.join("home");
    let bin = place.join("bin");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    for program in ["landfall", "landfall-server"] {
        let link = format!("../Cellar/landfall/7.0.0/bin/{program}");
        std::os::unix::fs::symlink(link, bin.join(program)).unwrap();
    }
    let readlink = ["/usr/bin/readlink", "/bin/readlink"]
        .map(Path::new)
        .into_iter()
        .find(|found| found.exists())
        .unwrap();
    let tools = released::bare_path(&place.join("tools"), &[("readlink", readlink)]);
    let path = std::env::join_paths([&bin, &tools]).unwrap();

    let out = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        Path::new(&path),
        &download,
        &[],
    );

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("brew upgrade landfall"));
    for program in ["landfall", "landfall-server"] {
        assert!(bin.join(program).is_symlink(), "{program}");
    }
    assert!(!home.join(".local/bin").exists());
}
