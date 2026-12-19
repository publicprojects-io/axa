use std::collections::BTreeMap;

use axa::{Result, error::Problems, extract::Json};
use axum::http::StatusCode;

/// The most problems one answer lists. A caller with more fixes these and sends again.
const MAX_PROBLEMS: usize = 20;
/// The longest question name an answer repeats, in bytes.
const MAX_NAME_BYTES: usize = 64;
/// The longest answer to a question, in characters.
const MAX_ANSWER_CHARS: usize = 200;

/// A form whose questions the caller names, so both the names and how many there are
/// come from outside.
#[derive(serde::Deserialize)]
pub struct Form {
    answers: BTreeMap<String, String>,
}

/// What is wrong with one answer: the name to point at, when it is fit to repeat, and
/// fixed text that quotes nothing the caller sent.
fn problem<'a>((name, answer): (&'a String, &String)) -> Option<(Option<&'a str>, &'static str)> {
    let is_plain = (1..=MAX_NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    if !is_plain {
        return Some((
            None,
            "has a name that is not 1 to 64 letters, digits, _ or -",
        ));
    }
    let is_fit = !answer.is_empty() && answer.chars().count() <= MAX_ANSWER_CHARS;
    (!is_fit).then_some((Some(name), "must be 1 to 200 characters"))
}

/// `take` stops the checking too, not only the list, so a body full of mistakes costs
/// no more than its first `MAX_PROBLEMS`.
fn check(form: &Form) -> Result<()> {
    let mut problems = Problems::new();
    for (name, detail) in form.answers.iter().filter_map(problem).take(MAX_PROBLEMS) {
        match name {
            Some(name) => problems.field(&["answers", name], detail),
            None => problems.field(&["answers"], detail),
        }
    }
    problems.finish()
}

pub async fn submit(Json(form): Json<Form>) -> Result<StatusCode> {
    check(&form)?;
    Ok(StatusCode::NO_CONTENT)
}
