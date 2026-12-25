//! The thread a launcher asks a Box to start in place of the default "please read issue N" one
//! (#438). It reaches the Box as `thread/` beside the Box files (`images/box/README.md`, "The
//! thread").

use serde::{Deserialize, Serialize};

use crate::actions::threads;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstThread {
    pub message: String,
    pub title: Option<String>,
    /// A model as `start_thread` takes it: `claude-opus-5-5`, `gpt-…` or `provider/model`.
    pub model: Option<String>,
    /// A link's source, framed as untrusted material (#613), which reaches the Box as
    /// `thread/source.md` beside the message and never in it.
    #[serde(default)]
    pub source: Option<String>,
}

impl FirstThread {
    /// The thread of what a launcher gave, or none without a message. Blank fields count as not given.
    pub fn given(message: Option<&str>, title: Option<&str>, model: Option<&str>) -> Option<Self> {
        let given = |field: Option<&str>| field.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Self {
            message: given(message)?,
            title: given(title),
            model: given(model),
            source: None,
        })
    }

    /// The files under `thread/` that `box.sh` reads. A title it lacks is the Box's default.
    pub fn files(&self) -> Vec<(&'static str, String)> {
        let (provider, model) = threads::provider_and_model(self.model.as_deref());
        let mut files = vec![
            ("thread/message", self.message.clone()),
            ("thread/provider", provider.to_owned()),
            ("thread/model", model.to_owned()),
        ];
        if let Some(title) = &self.title {
            files.push(("thread/title", title.clone()));
        }
        if let Some(source) = &self.source {
            files.push(("thread/source.md", source.clone()));
        }
        files
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_message_is_no_thread() {
        assert_eq!(FirstThread::given(None, Some("t"), Some("m")), None);
        assert_eq!(FirstThread::given(Some("  "), None, None), None);
    }

    #[test]
    fn files_carry_the_model_as_start_thread_reads_it() {
        let thread = FirstThread::given(Some("do it"), Some(" "), Some("gpt-5.5")).unwrap();
        assert_eq!(
            thread.files(),
            vec![
                ("thread/message", "do it".to_owned()),
                ("thread/provider", "codex".to_owned()),
                ("thread/model", "gpt-5.5".to_owned()),
            ]
        );
        let titled = FirstThread::given(Some("x"), Some("Sessions"), None).unwrap();
        assert!(titled.files().contains(&("thread/provider", "claudeAgent".to_owned())));
        assert!(titled.files().contains(&("thread/model", "claude-opus-5-5".to_owned())));
        assert!(titled.files().contains(&("thread/title", "Sessions".to_owned())));
    }
}
