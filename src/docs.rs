//! The served contract and skill guide. The checked-in sources keep the `<ENV>`
//! placeholder and the cookie-name placeholder; the real names are substituted here,
//! from the naming constants, so they cannot drift (docs/naming.md).

use crate::naming::{ENV_PREFIX, SESSION_COOKIE_INSECURE, SESSION_COOKIE_SECURE};

pub const OPENAPI_JSON: &str = include_str!("../contract/openapi.json");
pub const SKILL_MD: &str = include_str!("../contract/SKILL.md");

pub fn render(text: &str, cookie_secure: bool) -> String {
    let cookie = if cookie_secure {
        SESSION_COOKIE_SECURE
    } else {
        SESSION_COOKIE_INSECURE
    };
    text.replace("<ENV>", ENV_PREFIX)
        .replace("\"SESSION_COOKIE\"", &format!("\"{cookie}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_substituted_from_the_constants() {
        let o = render(OPENAPI_JSON, true);
        assert!(!o.contains("<ENV>") && !o.contains("\"SESSION_COOKIE\""));
        assert!(o.contains(SESSION_COOKIE_SECURE));
        assert!(render(OPENAPI_JSON, false).contains(&format!("\"{SESSION_COOKIE_INSECURE}\"")));
        assert!(!render(SKILL_MD, true).contains("<ENV>"));
        serde_json::from_str::<serde_json::Value>(&o).expect("served contract is valid JSON");
    }
}
