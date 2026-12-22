//! What is typed in a masked field (a credential's value) stays out of the
//! socket's replies: the framework's tree reads a field's text whether it is
//! drawn as dots or not.

use serde_json::Value;
use zgx::widgets::Ui;

const DOTS: &str = "•••";
/// Where the framework's replies cut a long text.
const CUTS: [usize; 5] = [40, 60, 120, 200, usize::MAX];

/// The text of every masked field in the window.
pub fn typed(ui: &Ui) -> Vec<String> {
    let scene = ui.scene.borrow();
    let mut nodes = vec![scene.root()];
    let mut found = Vec::new();
    while let Some(node) = nodes.pop() {
        if let Some(editor) = ui.editor(node).filter(|editor| editor.is_secure()) {
            found.push(editor.value().get());
        }
        nodes.extend(scene.children(node));
    }
    found.retain(|text| !text.is_empty());
    found
}

/// `reply` with every one of `secrets` as dots.
pub fn hide(reply: String, secrets: &[String]) -> String {
    if secrets.is_empty() {
        return reply;
    }
    match serde_json::from_str::<Value>(&reply) {
        Ok(mut value) => {
            let shown: Vec<String> = secrets.iter().flat_map(|secret| forms(secret)).collect();
            hide_in(&mut value, &shown);
            value.to_string()
        }
        Err(error) => super::reply_json(false, format!("The reply could not be checked for a typed secret. {error}")),
    }
}

/// `secret` as a reply may write it: on one line, whole or cut.
fn forms(secret: &str) -> Vec<String> {
    let line = secret.replace('\n', "⏎");
    let mut forms = vec![secret.to_string(), line.clone()];
    for cut in CUTS {
        if line.chars().count() > cut {
            forms.push(line.chars().take(cut).chain(['…']).collect());
        }
    }
    forms
}

fn hide_in(value: &mut Value, forms: &[String]) {
    match value {
        Value::String(text) => {
            for form in forms.iter().filter(|form| !form.is_empty()) {
                *text = text.replace(&format!("{form:?}"), &format!("{DOTS:?}"));
                if text == form {
                    *text = DOTS.into();
                }
                // `node` writes a field and its value on a line, unquoted.
                let lines = text.split('\n').map(|line| match line.strip_suffix(form.as_str()) {
                    Some(name) if name.ends_with(char::is_whitespace) => format!("{name}{DOTS}"),
                    _ => line.to_string(),
                });
                *text = lines.collect::<Vec<_>>().join("\n");
            }
        }
        Value::Array(values) => values.iter_mut().for_each(|value| hide_in(value, forms)),
        Value::Object(values) => values.values_mut().for_each(|value| hide_in(value, forms)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hidden(text: &str, secret: &str) -> String {
        let reply = json!({"ok": true, "text": text, "data": [{"value": secret}]}).to_string();
        let reply: Value = serde_json::from_str(&hide(reply, &[secret.to_string()])).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["data"][0]["value"], DOTS);
        reply["text"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_typed_secret_is_dots_wherever_a_reply_has_it() {
        assert_eq!(hidden("@1 textbox \"Value\" =\"a\\\"b\" focused\n  @2 \"a\\\"b\"", "a\"b"), "@1 textbox \"Value\" =\"•••\" focused\n  @2 \"•••\"");
        assert_eq!(hidden("value   s3cret\nbox  1x1", "s3cret"), "value   •••\nbox  1x1");
        let long = "k".repeat(300);
        for cut in CUTS {
            let cut: String = long.chars().take(cut).collect();
            assert!(!hidden(&format!("=\"{cut}…\""), &long).contains("kk"));
        }
    }

    /// One letter typed so far does not blot out the rest of the tree.
    #[test]
    fn the_rest_of_a_reply_stays() {
        assert_eq!(hidden("@1 button \"Save\" =\"a\"", "a"), "@1 button \"Save\" =\"•••\"");
    }
}
