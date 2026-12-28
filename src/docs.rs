//! The served contract and skill guide. The checked-in sources keep the cookie-name
//! placeholder; the real name is substituted here from the naming constants, so it
//! cannot drift (docs/reference/naming.md). D116: operator variables are bare, unprefixed names
//! and need no substitution.

use crate::naming::{SESSION_COOKIE_INSECURE, SESSION_COOKIE_SECURE};

pub const OPENAPI_JSON: &str = include_str!("../contract/openapi.json");
pub const SKILL_MD: &str = include_str!("../contract/SKILL.md");

pub const SKILL_REFERENCE_MD: &str = include_str!("../contract/SKILL-reference.md");

/// The stand-in management URL the guides are written with; startup serves the real one.
pub const EXAMPLE_URL: &str = "https://manage.example.com";

pub fn guide(text: &str, cookie_secure: bool, management_url: &str) -> String {
    render(text, cookie_secure).replace(EXAMPLE_URL, management_url.trim_end_matches('/'))
}

pub fn render(text: &str, cookie_secure: bool) -> String {
    let cookie = if cookie_secure {
        SESSION_COOKIE_SECURE
    } else {
        SESSION_COOKIE_INSECURE
    };
    text.replace("\"SESSION_COOKIE\"", &format!("\"{cookie}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_substituted_from_the_constants() {
        let o = render(OPENAPI_JSON, true);
        assert!(!o.contains("\"SESSION_COOKIE\""));
        assert!(o.contains(SESSION_COOKIE_SECURE));
        assert!(render(OPENAPI_JSON, false).contains(&format!("\"{SESSION_COOKIE_INSECURE}\"")));
        assert!(render(SKILL_REFERENCE_MD, true).contains("MANAGEMENT_KEY"));
        serde_json::from_str::<serde_json::Value>(&o).expect("served contract is valid JSON");
    }
}
