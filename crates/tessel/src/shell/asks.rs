use super::*;
use serde_json::Value;
use tessel_proto::activity::COMMAND_IN_A_ROW;

const TALL: f32 = 330.;
const TALL_OF_SEVERAL: f32 = 160.;
const LONGEST: usize = 20_000;

pub(crate) fn told_whole(s: &SessionSummary) -> bool {
    let Some(said) = s.activity.as_deref().and_then(|a| a.strip_prefix("wants to: ")).map(str::trim) else { return false };
    if said.ends_with('…') {
        return false;
    }
    match said.strip_prefix("running ") {
        Some(cmd) => cmd.chars().count() <= COMMAND_IN_A_ROW && without_cd(cmd) == cmd,
        None => ["searching the web for ", "fetching "].iter().any(|k| said.starts_with(k)),
    }
}

#[derive(Debug, PartialEq)]
struct Part {
    label: String,
    text: String,
    code: bool,
    block: bool,
}

fn part(label: &str, text: &str, code: bool) -> Part {
    let block = code || text.contains('\n') || text.chars().count() > 80;
    let text = match text.char_indices().nth(LONGEST) {
        Some((at, _)) => format!("{}\n… and {} more characters", &text[..at], text[at..].chars().count()),
        None if text.is_empty() => "Empty".to_owned(),
        None => text.to_owned(),
    };
    Part { label: label.to_owned(), text, code, block }
}

fn parts(tool: &str, input: &Value) -> Vec<Part> {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    if !tool.starts_with("mcp__") {
        if let Some(cmd) = s(input, "command") {
            return vec![part("", &cmd, true)];
        }
        if let Some(path) = s(input, "file_path").or_else(|| s(input, "notebook_path")) {
            let mut out = vec![part("", &path, true)];
            out.extend(s(input, "content").or_else(|| s(input, "new_source")).map(|t| part("Contents", &t, true)));
            let several = input.get("edits").and_then(Value::as_array).cloned().unwrap_or_default();
            for e in std::iter::once(input).chain(&several) {
                if let (Some(old), Some(new)) = (s(e, "old_string"), s(e, "new_string")) {
                    out.push(part("Takes out", &old, true));
                    out.push(part("Puts in", &new, true));
                }
            }
            return out;
        }
    }
    let Some(fields) = input.as_object() else { return Vec::new() };
    let mut out: Vec<Part> = fields
        .iter()
        .filter_map(|(k, v)| {
            let label = sentence(&k.replace(['_', '-'], " "));
            Some(match v {
                Value::Null => return None,
                Value::String(t) => part(&label, t, false),
                Value::Bool(b) => part(&label, if *b { "Yes" } else { "No" }, false),
                Value::Number(n) => part(&label, &n.to_string(), false),
                Value::Array(a) if a.iter().all(Value::is_string) => part(&label, &a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "), false),
                other => part(&label, &serde_json::to_string_pretty(other).unwrap_or_default(), true),
            })
        })
        .collect();
    out.sort_by_key(|x| x.block);
    out
}

fn height(parts: &[Part]) -> f32 {
    16. + parts
        .iter()
        .map(|x| {
            let lines = x.text.lines().map(|l| 1 + l.chars().count() / 80).sum::<usize>().max(1) as f32;
            6. + lines * 17. + if x.block && !x.label.is_empty() { 17. } else { 0. }
        })
        .sum::<f32>()
}

pub(super) fn title(req: &PermissionRequest) -> (String, String) {
    if let Some((name, server)) = tessel_proto::activity::outside_tool(&req.tool) {
        return (sentence(&name), format!("in {server}"));
    }
    let (_, kind, what, _) = tool_parts(&req.tool, &req.input);
    (kind, what)
}

pub(super) fn whole_el(ix: usize, several: bool, req: &PermissionRequest, at: &gpui::ScrollHandle, p: &Palette) -> Option<AnyElement> {
    let parts = parts(&req.tool, &req.input);
    if parts.is_empty() {
        return None;
    }
    let tall = if several { TALL_OF_SEVERAL } else { TALL };
    let more = if at.bounds().size.height > px(0.) { at.max_offset().y + at.offset().y > px(4.) } else { height(&parts) > tall };
    let tile = v_flex()
        .id(SharedString::from(format!("ask-whole-{ix}")))
        .test_support()
        .w_full()
        .max_h(px(tall))
        .overflow_y_scroll()
        .track_scroll(at)
        .px(px(10.))
        .py(px(8.))
        .gap(px(6.))
        .rounded(px(theme::R_TILE))
        .bg(p.label.opacity(0.05))
        .children(parts.into_iter().map(|x| {
            let label = (!x.label.is_empty()).then(|| div().flex_shrink_0().set(Type::Callout).text_color(p.secondary).child(x.label));
            let text = div().min_w_0().set(if x.code { Type::Code } else { Type::Body }).text_color(p.label).child(x.text);
            if x.block {
                v_flex().w_full().flex_shrink_0().gap(px(6.)).when(label.is_some(), |d| d.pt(px(4.))).children(label).child(text.w_full()).into_any_element()
            } else {
                h_flex().w_full().flex_shrink_0().items_start().gap(px(8.)).children(label.map(|l| l.w(px(96.)).truncate())).child(text.flex_1()).into_any_element()
            }
        }));
    Some(
        v_flex()
            .pl(px(ASK_INDENT))
            .gap(px(4.))
            .child(tile)
            .when(more, |d| d.child(div().id("ask-more").test_support().set(Type::Subheadline).text_color(p.secondary).child("Scroll for the rest")))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{LONGEST, TALL, height, part, parts, told_whole};
    use serde_json::json;

    #[test]
    fn only_what_is_told_whole_can_be_allowed_at_a_glance() {
        let mut s = crate::shots::sessions(None).remove(0);
        for (said, whole) in [
            ("wants to: running rm -rf build", true),
            ("wants to: fetching https://example.com", true),
            ("wants to: running python3 - <<EOF …", false),
            ("wants to: running cd /srv && rm -rf .", false),
            ("wants to: delete the build folder", false),
            ("wants to: writing notes.md", false),
            ("wants to: send reply in mail: Re: Hi", false),
            ("running cargo test", false),
        ] {
            s.activity = Some(said.into());
            assert_eq!(told_whole(&s), whole, "{said}");
        }
    }

    #[test]
    fn a_reply_is_readable_before_it_is_sent() {
        let got = parts("mcp__mail__send_reply", &json!({"body": "Hi Ana,\n\nIt's gone.", "to": "ana@example.com", "cc": ["a@b.c", "d@e.f"], "draft": false, "thread": null, "more": {"a": 1}}));
        let said: Vec<(&str, &str, bool)> = got.iter().map(|x| (x.label.as_str(), x.text.as_str(), x.block)).collect();
        assert_eq!(said, [("To", "ana@example.com", false), ("Cc", "a@b.c, d@e.f", false), ("Draft", "No", false), ("Body", "Hi Ana,\n\nIt's gone.", true), ("More", "{\n  \"a\": 1\n}", true)]);
    }

    #[test]
    fn a_file_shows_what_goes_into_it() {
        let got = parts("Write", &json!({"file_path": "/a/b.txt", "content": "x"}));
        assert_eq!(got.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["/a/b.txt", "x"]);
        let got = parts("Edit", &json!({"file_path": "/a/b.txt", "old_string": "x", "new_string": ""}));
        assert_eq!(got.iter().map(|x| (x.label.as_str(), x.text.as_str())).collect::<Vec<_>>(), [("", "/a/b.txt"), ("Takes out", "x"), ("Puts in", "Empty")]);
    }

    #[test]
    fn more_than_fits_says_to_scroll() {
        let tall = |n: usize| height(&parts("mcp__mail__send_reply", &json!({"to": "a@b.c", "body": "line\n".repeat(n)}))) > TALL;
        assert!(!tall(5) && tall(20));
    }

    #[test]
    fn what_is_cut_says_so() {
        let got = part("Body", &"é".repeat(LONGEST + 5), false);
        assert!(got.text.ends_with("… and 5 more characters"), "{}", &got.text[got.text.len() - 60..]);
    }
}
