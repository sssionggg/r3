#![forbid(unsafe_code)]

//! The things a shortcut or a panel's button may do without the user being asked. All of them move
//! around r3 or prepare text for the user; none sends a message, answers a request, or changes a
//! thread. What does is in [`super::permission`].

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Palette,
    NewThread,
    Settings,
    Customize,
    FocusComposer,
    ToggleSidebar,
    ToggleTerminal,
    ToggleRightPanel,
    ToggleDetails,
    ToggleTheme,
    /// One of r3's pages, or a panel's.
    Page(String),
    Thread(String),
    /// Puts text in the message field, for the user to send.
    Insert(String),
    Copy(String),
    Url(String),
}

const PLAIN: [(&str, Command, &str); 10] = [
    ("palette", Command::Palette, "open the command palette"),
    ("new-thread", Command::NewThread, "start a thread"),
    ("settings", Command::Settings, "open Settings"),
    ("customize", Command::Customize, "open Settings > Customize"),
    ("focus-composer", Command::FocusComposer, "go to the message field"),
    ("toggle-sidebar", Command::ToggleSidebar, "show or hide the thread list"),
    ("toggle-terminal", Command::ToggleTerminal, "show or hide the terminal"),
    ("toggle-right-panel", Command::ToggleRightPanel, "show or hide the right panel"),
    ("toggle-details", Command::ToggleDetails, "show or hide thread details"),
    ("toggle-theme", Command::ToggleTheme, "switch between light and dark"),
];

impl Command {
    pub fn parse(s: &str) -> Result<Command, String> {
        if let Some((_, command, _)) = PLAIN.iter().find(|(name, ..)| *name == s) {
            return Ok(command.clone());
        }
        match s.split_once(':') {
            Some((_, "")) => Err(format!("\"{s}\" needs something after the colon")),
            Some(("page", id)) => Ok(Command::Page(id.to_owned())),
            Some(("thread", id)) => Ok(Command::Thread(id.to_owned())),
            Some(("insert", text)) => Ok(Command::Insert(text.to_owned())),
            Some(("copy", text)) => Ok(Command::Copy(text.to_owned())),
            Some(("url", url)) => web_url(url).map(Command::Url),
            _ => Err(format!(
                "no command is called \"{s}\" (there are {}, page:<name>, thread:<id>, \
                 insert:<text>, copy:<text>, url:<https address>)",
                PLAIN.iter().map(|(name, ..)| *name).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    /// The commands and what they do, for the guide.
    pub fn help() -> String {
        PLAIN
            .iter()
            .map(|(name, _, what)| format!("- `{name}`: {what}\n"))
            .collect()
    }
}

/// `url`, if a browser would open it as a page.
pub fn web_url(url: &str) -> Result<String, String> {
    match url::Url::parse(url) {
        Ok(parsed) if matches!(parsed.scheme(), "https" | "http") && parsed.has_host() => {
            Ok(parsed.to_string())
        }
        _ => Err(format!("\"{url}\" is not a web address")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_words_or_have_an_argument() {
        assert_eq!(Command::parse("palette"), Ok(Command::Palette));
        assert_eq!(Command::parse("page:usage"), Ok(Command::Page("usage".to_owned())));
        assert_eq!(
            Command::parse("insert:Summarize: today"),
            Ok(Command::Insert("Summarize: today".to_owned()))
        );
        assert_eq!(
            Command::parse("url:https://example.com/a"),
            Ok(Command::Url("https://example.com/a".to_owned()))
        );
        for bad in ["fly", "page:", "url:javascript:alert(1)", "url:file:///etc/passwd", "send:hi"] {
            assert!(Command::parse(bad).is_err(), "{bad}");
        }
    }
}
