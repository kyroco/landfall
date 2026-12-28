//! The flags a command is given, checked once before it runs, so a flag it
//! does not know, or one left without its value, stops it with a sentence
//! instead of being passed over. Shared by `landfall` and `landfall-server`.

/// What one command takes: the flags that take a value, the flags that stand alone, and how many words it takes before or between them.
pub struct Takes<'a> {
    pub valued: &'a [&'a str],
    pub alone: &'a [&'a str],
    pub words: usize,
}

/// `args`, given to `command`, with its words first, wherever they were typed, then its flags, each `--flag=value` made `--flag value`,
/// once each flag is one `takes` names and each that takes a value has one; else the one sentence that says what is wrong.
pub fn checked(command: &str, args: &[String], takes: &Takes) -> Result<Vec<String>, String> {
    let mut words = vec![];
    let mut out = vec![];
    let mut given = args.iter();
    while let Some(arg) = given.next() {
        if !arg.starts_with("--") {
            if words.len() == takes.words {
                return Err(format!(
                    "{command} does not take {arg:?}; {command} --help says what it takes."
                ));
            }
            // A command reads its words from the front, so a word typed after a flag counts the same (LAND-142).
            words.push(arg.clone());
            continue;
        }
        let (name, joined) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        if takes.alone.contains(&name) {
            if joined.is_some() {
                return Err(format!("{name} takes no value; give it alone."));
            }
            out.push(name.to_string());
        } else if takes.valued.contains(&name) {
            let value = joined
                .or_else(|| given.next().filter(|next| !next.starts_with("--")).cloned())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    format!("{name} takes a value after it; give it one, then try again.")
                })?;
            out.push(name.to_string());
            out.push(value);
        } else {
            return Err(format!(
                "{command} has no flag {name}; {command} --help lists the flags it takes."
            ));
        }
    }
    words.extend(out);
    Ok(words)
}
