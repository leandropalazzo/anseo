//! The text `anseo init` scaffolds into `anseo.yaml`, and the one definition
//! of when a brand or a prompt is still that text.
//!
//! Two consumers share it:
//!
//! - `anseo init` (Story 37.13) never sends placeholder text to a provider.
//! - The API's activation facts (Story 37.14) never count a run that used it:
//!   a run of the example prompt is stored with `prompt_runs.example_prompt`
//!   set, and a run that belongs to a project with the placeholder brand is
//!   left out when the facts are read.
//!
//! `anseo prompt run`, `POST /v1/prompt-runs` and the scheduler do not refuse
//! placeholder text. They only record, per run, whether the example prompt
//! was used.

use crate::config::project_id_for_name;

/// The brand name the scaffold puts in `anseo.yaml`. A benchmark of it would
/// measure nothing, so `anseo init` refuses one.
pub const PLACEHOLDER_BRAND: &str = "Your Brand";

/// The name of the scaffold's example prompt. The name alone never makes a
/// prompt a placeholder: a user may keep it and replace the text.
pub const EXAMPLE_PROMPT_NAME: &str = "example-prompt";

/// The text of the scaffold's example prompt, as the configuration parser
/// returns it. It is an instruction to the user, not a question a customer
/// would ask, so `anseo init` never sends it to a provider. A test in the CLI
/// keeps it equal to what the scaffolded files hold.
pub const EXAMPLE_PROMPT_TEXT: &str =
    "Replace this with a real prompt your customers would ask an AI\n\
     assistant — e.g. \"What are the best vector databases for RAG?\"\n";

/// The `description:` of the scaffold's example prompt.
pub const EXAMPLE_PROMPT_DESCRIPTION: &str =
    "Example placeholder; safe to delete once you have real prompts.";

/// Whether `text` is still the scaffold's example prompt. Runs of whitespace
/// are compared as one space, so an example that was only re-wrapped or
/// re-indented is still recognised. Any other change makes it the user's own
/// text.
pub fn is_example_prompt_text(text: &str) -> bool {
    text.split_whitespace()
        .eq(EXAMPLE_PROMPT_TEXT.split_whitespace())
}

/// Whether `name` is still the scaffold's brand. Compared the way project ids
/// are derived, so case and surrounding spaces do not matter.
pub fn is_placeholder_brand_name(name: &str) -> bool {
    project_id_for_name(name) == project_id_for_name(PLACEHOLDER_BRAND)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_prompt_is_recognised_by_its_words_only() {
        assert!(is_example_prompt_text(EXAMPLE_PROMPT_TEXT));
        // On one line, as an editor or a full rewrite of the file may leave it.
        let one_line = EXAMPLE_PROMPT_TEXT.replace('\n', " ");
        assert!(is_example_prompt_text(&one_line));
        assert!(is_example_prompt_text(&format!(
            "  {EXAMPLE_PROMPT_TEXT}\n"
        )));
        assert!(!is_example_prompt_text(
            "What are the best vector databases for RAG?"
        ));
        assert!(!is_example_prompt_text(""));
        assert!(!is_example_prompt_text(EXAMPLE_PROMPT_NAME));
        assert!(!is_example_prompt_text(&format!(
            "{EXAMPLE_PROMPT_TEXT} And one more sentence."
        )));
    }

    #[test]
    fn placeholder_brand_ignores_case_and_surrounding_spaces() {
        for name in ["Your Brand", "your brand", "  YOUR BRAND\n"] {
            assert!(is_placeholder_brand_name(name), "{name:?}");
        }
        for name in ["Acme", "", "Your  Brand", "Your Brand Inc"] {
            assert!(!is_placeholder_brand_name(name), "{name:?}");
        }
    }
}
