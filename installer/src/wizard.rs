use laravel::console::{Choice, Console, PromptError};
use std::io;

/// Present native Laravel prompts without involving the target application.
pub struct Wizard<'a>(pub Option<&'a mut Console>);

impl Wizard<'_> {
    pub fn interactive(&self) -> bool {
        self.0.as_deref().is_some_and(Console::is_interactive)
    }

    pub fn section(&mut self, title: &str) {
        if let Some(console) = &mut self.0 {
            console.step(title);
        }
    }

    pub fn note(&mut self, title: &str, message: &str) {
        if let Some(console) = &mut self.0 {
            console.note(title, message);
        }
    }

    pub async fn choose(
        &mut self,
        question: &str,
        labels: &[&str],
        default: usize,
    ) -> io::Result<usize> {
        let choices = labels
            .iter()
            .enumerate()
            .map(|(index, label)| Choice::new(index, *label));
        self.console()?
            .choice(question, choices)
            .default(default)
            .await
            .map_err(prompt_error)
    }

    pub async fn multi(
        &mut self,
        question: &str,
        labels: &[&str],
        default: &str,
    ) -> io::Result<String> {
        let choices = labels.iter().map(|label| Choice::from(*label));
        let selected = labels
            .iter()
            .filter(|label| crate::options::has(default, label));
        let prompt = self
            .console()?
            .multiselect(question, choices)
            .default(selected.copied())
            .searchable();
        let selected = prompt.await.map_err(prompt_error)?;
        if selected.is_empty() {
            Ok("none".into())
        } else {
            Ok(selected.join(","))
        }
    }

    pub async fn input(&mut self, question: &str, default: &str) -> io::Result<String> {
        self.console()?
            .ask(question)
            .default(default)
            .await
            .map_err(prompt_error)
    }

    fn console(&mut self) -> io::Result<&mut Console> {
        self.0
            .as_deref_mut()
            .ok_or_else(|| io::Error::other("This prompt requires a terminal"))
    }
}

fn prompt_error(error: PromptError) -> io::Error {
    match error {
        PromptError::Cancelled => io::Error::new(io::ErrorKind::Interrupted, error),
        error => io::Error::other(error),
    }
}
