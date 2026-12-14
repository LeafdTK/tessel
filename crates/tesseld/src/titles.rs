pub fn wants_title(title: &str) -> bool {
    let t = title.trim();
    let first = t.chars().next();
    t.chars().count() > 60 || t.contains('?') || t.contains('\n') || first.is_some_and(|c| c.is_lowercase()) || t.matches(". ").count() >= 1
}

pub fn stand_in(title: &str) -> String {
    let line = title.trim().lines().next().unwrap_or_default().trim();
    let short: String = line.chars().take(57).collect();
    let mut out = if line.chars().count() > 57 { format!("{}…", short.trim_end()) } else { short };
    if let Some(c) = out.chars().next().filter(|c| c.is_lowercase()) {
        out = c.to_uppercase().chain(out.chars().skip(1)).collect();
    }
    out
}

pub fn clean(answer: &str) -> Option<String> {
    let t = answer.lines().map(str::trim).find(|l| !l.is_empty())?.trim_matches(|c: char| c == '"' || c == '\'' || c == '.' || c == '`').trim().to_owned();
    (!t.is_empty() && t.chars().count() <= 70).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_gets_a_title_and_a_title_is_left_alone() {
        assert!(wants_title("can we fix this? we made a pr but it didn't work"));
        assert!(wants_title("let's do #50"));
        assert!(wants_title("go through #orchard-support and fix what people have been asking for since fri nov 20"));
        assert!(!wants_title("Fix status page showing \"Failed to fetch\""));
        assert!(!wants_title("Add device (GPU) passthrough for pods"));
    }

    #[test]
    fn until_it_has_one_it_shows_a_tidy_first_line() {
        assert_eq!(stand_in("let's do #50"), "Let's do #50");
        assert!(stand_in(&"a".repeat(100)).ends_with('…'));
        assert_eq!(clean("\"Fix the X-Access-Token bypass.\"\n"), Some("Fix the X-Access-Token bypass".into()));
        assert_eq!(clean(""), None);
    }
}
