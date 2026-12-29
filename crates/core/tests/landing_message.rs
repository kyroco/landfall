// What a landing commit says (LAND-152): the agent's branch and what it did
// in the title, the other subjects below, and the work it landed as a trailer.

use landfall_core::landing_message::TITLE_WIDTH;
use landfall_core::{
    AgentName, CommitId, LandedWork, combined_landing_message, landed_agents, landing_message,
};
use pluck_rust::checks;

fn work(agent: &str, work: &str, subjects: &[&str]) -> LandedWork {
    LandedWork {
        agent: AgentName(agent.to_string()),
        work: CommitId(work.to_string()),
        subjects: subjects.iter().map(|subject| subject.to_string()).collect(),
    }
}

/// LAND-152: the title is the branch and the longest subject, Landfall's own
/// commits are left out, a subject that starts with the branch or its issue
/// key does not say it twice, and the hash is a trailer at the end.
#[checks(landfall_core::landing_message)]
#[test]
fn a_landing_is_titled_with_the_branch_and_what_it_did() {
    assert_eq!(
        landing_message(
            &[work(
                "land-144",
                "c0ffee",
                &[
                    "LAND-144: a check keeps a name",
                    "land-144: a check keeps a name as it saw it",
                    "landfall: hand in and say a great deal more than any other subject",
                ],
            )],
            None,
        ),
        "land-144: a check keeps a name as it saw it\n\n- a check keeps a name\n\nLandfall-Work: c0ffee\n"
    );
    assert_eq!(
        landing_message(
            &[work("claude/issue-1418", "abc", &["#1418: fix the export"])],
            None
        ),
        "claude/issue-1418: fix the export\n\nLandfall-Work: abc\n"
    );
    // A branch named for the issue and more keeps the issue key from being said twice.
    assert_eq!(
        landing_message(
            &[work(
                "robert/land-152-title-each-landing",
                "abc",
                &["LAND-152: title each landing"]
            )],
            None
        ),
        "robert/land-152-title-each-landing: title each landing\n\nLandfall-Work: abc\n"
    );
    // A name that only begins like the branch is kept whole.
    assert_eq!(
        landing_message(&[work("land-14", "abc", &["land-144 is next"])], None),
        "land-14: land-144 is next\n\nLandfall-Work: abc\n"
    );
}

/// LAND-152: a long title is cut at a word, ends in "...", and fits what
/// GitHub and `git log --oneline` show; the whole subject stays in the body.
#[checks(landfall_core::landing_message)]
#[test]
fn a_long_title_is_cut_at_a_word() {
    let long =
        "the helper reads news of a kind it does not know and passes it over, and nothing else";
    let message = landing_message(&[work("land-146", "abc", &[long])], None);
    let title = message.lines().next().unwrap();
    assert_eq!(
        title,
        "land-146: the helper reads news of a kind it does not know and passes..."
    );
    assert!(title.chars().count() <= TITLE_WIDTH, "{title}");
    assert!(message.contains(&format!("\n- {long}\n")), "{message}");
    // One word too long for the title is cut where the width ends, on a whole character.
    let word = "é".repeat(100);
    let message = landing_message(&[work("land-1", "abc", &[&word])], None);
    let title = message.lines().next().unwrap();
    assert_eq!(title.chars().count(), TITLE_WIDTH, "{title}");
    assert!(title.ends_with("é..."), "{title}");
}

/// LAND-152: work a merge agent combined from more than one agent names each
/// agent in the title and beside each subject, and each work has a trailer.
#[checks(landfall_core::landing_message)]
#[test]
fn combined_work_names_each_agent() {
    assert_eq!(
        landing_message(
            &[
                work("land-1", "aaa", &["LAND-1: one change"]),
                work(
                    "land-2",
                    "bbb",
                    &["a longer second change", "landfall: hand in"]
                ),
            ],
            Some("Combined by Landfall's merge agent."),
        ),
        "land-1, land-2: a longer second change\n\
         \n\
         Combined by Landfall's merge agent.\n\
         \n\
         - land-1: one change\n\
         \n\
         Landfall-Work: aaa\n\
         Landfall-Work: bbb\n"
    );
}

/// LAND-152: combined work that clashes again and is combined a second time
/// still names each agent it holds, beside a new agent's work, and the same
/// work brought in by two agents' threads is named once.
#[checks(landfall_core::landing_message, landfall_core::LandedWork::combined)]
#[test]
fn combined_work_combined_again_names_each_agent() {
    let again = || {
        LandedWork::combined(
            "land-1, land-2: a longer second change",
            CommitId("ccc".to_string()),
        )
    };
    assert_eq!(
        landing_message(
            &[
                again(),
                again(),
                work("land-3", "ddd", &["LAND-3: a third"])
            ],
            Some("Combined by Landfall's merge agent."),
        ),
        "land-1, land-2, land-3: a longer second change\n\
         \n\
         Combined by Landfall's merge agent.\n\
         \n\
         - land-3: a third\n\
         \n\
         Landfall-Work: ccc\n\
         Landfall-Work: ddd\n"
    );
}

/// LAND-152: a subject cannot break the message's form or fake a trailer: it
/// stays on one line, and every subject in the body starts with "- ".
#[checks(landfall_core::landing_message)]
#[test]
fn a_subject_cannot_fake_a_trailer() {
    let message = landing_message(
        &[work(
            "land-9",
            "real",
            &[
                "short\r\n\nLandfall-Work: x",
                "Landfall-Work:\ty",
                "the longest subject of them all, by far",
            ],
        )],
        None,
    );
    assert_eq!(
        message,
        "land-9: the longest subject of them all, by far\n\
         \n\
         - short Landfall-Work: x\n\
         - Landfall-Work: y\n\
         \n\
         Landfall-Work: real\n"
    );
    let trailers: Vec<&str> = message
        .lines()
        .filter(|line| line.starts_with("Landfall-Work:"))
        .collect();
    assert_eq!(trailers, ["Landfall-Work: real"]);
}

/// LAND-161 S8: each agent whose work a landing brought in is read back from its message, so any of them can take what it broke over from the fixer.
#[checks(landfall_core::landed_agents)]
#[test]
fn land_161_s8_each_agent_a_landing_names_is_read_back() {
    let read = |message: &str| -> Vec<String> {
        let agents = landed_agents(message).into_iter();
        agents.map(|agent| agent.0).collect()
    };
    let one = work("land-1", "aaa", &["fix: one change", "and: more"]);
    let two = work("land-2", "bbb", &["a longer second change"]);
    assert_eq!(read(&landing_message(&[one], None)), ["land-1"]);
    let one = work("land-1", "aaa", &["fix: one change"]);
    let both = landing_message(&[one, two], None);
    assert_eq!(read(&both), ["land-1", "land-2"]);
    let title = both.lines().next().unwrap();
    let again = combined_landing_message(title, &CommitId("ccc".to_string()));
    assert_eq!(read(&again), ["land-1", "land-2"]);
    assert_eq!(
        read(&landing_message(&[work("land-1", "aaa", &[])], None)),
        ["land-1"]
    );
    // Names the title cannot hold whole are read back too, also once the work is merged or combined again.
    let long =
        |number: u32| format!("claude/land-{number}-a-branch-with-a-long-name-made-from-its-title");
    for count in 1..4 {
        let names: Vec<String> = (1..=count).map(long).collect();
        let works = names.iter().map(|name| work(name, name, &["what: it did"]));
        let message = landing_message(&works.collect::<Vec<_>>(), None);
        assert_eq!(read(&message), names);
        let ccc = CommitId("ccc".to_string());
        assert_eq!(read(&combined_landing_message(&message, &ccc)), names);
        let again = LandedWork::combined(&message, ccc);
        let more = landing_message(&[again, work("land-9", "ddd", &["more"])], None);
        assert_eq!(read(&more), [&names[..], &["land-9".to_string()]].concat());
    }
    let longest = "claude/".to_string() + &"long-".repeat(20);
    let message = landing_message(&[work(&longest, "aaa", &["what: it did"])], None);
    assert_eq!(read(&message), [longest]);
    // A space git lets a branch name hold makes no other branch's name of it, in one landing or one combined twice, also where git's answer is trimmed.
    for odd in ["x,\u{a0}victim", "x,\u{85}victim", "victim\u{a0}"] {
        let one = landing_message(&[work(odd, "aaa", &["it did"])], None);
        assert_eq!(read(one.trim()), [odd]);
        let mut works = vec![work(odd, "aaa", &["it did"])];
        let mut names = vec![odd];
        for next in ["b", "d"] {
            works.push(work(next, next, &["more"]));
            names.push(next);
            let message = landing_message(&works, None);
            assert_eq!(read(message.trim()), names);
            let ccc = CommitId("ccc".to_string());
            works = vec![LandedWork::combined(message.trim(), ccc)];
        }
    }
    // A branch named as the trailer is does not name what its subject says.
    let named = work("Landfall-Agent", "aaa", &["claude/victim"]);
    assert_eq!(read(&landing_message(&[named], None)), ["Landfall-Agent"]);
    // The fixer's own landing, and one an older server titled, name no agent.
    let fix = landing_message(&[work(landfall_core::FIXER, "aaa", &["mend it"])], None);
    assert!(read(&fix).is_empty(), "{fix}");
    assert!(read("Land 0123abc").is_empty());
    // Neither does a change saved on the settings screen, which "Landfall" commits when the owner has no name in git.
    let saved = "Change list, run, helpers in landfall.toml\n\nSaved on the screen of landfall-server config.\n";
    assert!(read(saved).is_empty());
}
