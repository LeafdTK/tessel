use serde_json::Value;
use tessel_proto::{DaemonSettings, Millis};

pub(super) fn merge(into: &mut Value, patch: &Value, at: &str) -> Result<(), String> {
    let (Some(known), Some(patch)) = (into.as_object_mut(), patch.as_object()) else {
        return Err(format!("{at} changes with an object, like {}", if at == "notify" { "{\"finished\": false}" } else { "{\"on\": true}" }));
    };
    for (k, v) in patch {
        let Some(slot) = known.get_mut(k) else {
            let mut names: Vec<&str> = known.keys().map(String::as_str).filter(|k| *k != "changed_ms").collect();
            names.sort_unstable();
            return Err(format!("there's no setting \"{at}.{k}\". {at} has: {}", names.join(", ")));
        };
        if slot.is_object() {
            merge(slot, v, &format!("{at}.{k}"))?;
        } else {
            *slot = v.clone();
        }
    }
    Ok(())
}

pub(super) fn check(was: &DaemonSettings, next: &mut DaemonSettings, patch: Option<&Value>, now: Millis) -> Result<(), String> {
    let Some(notify) = next.notify.as_mut() else { return Ok(()) };
    if !notify.quiet.valid() {
        return Err("quiet hours are minutes after midnight, 0 to 1439".into());
    }
    let carried = patch.is_some_and(|p| p.get("changed_ms").is_some());
    if !carried && was.notify.as_ref() != Some(notify) {
        notify.changed_ms = now;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tessel_proto::Notify;

    #[test]
    fn a_part_changes_and_the_rest_stays() {
        let mut all = serde_json::to_value(Notify::default()).unwrap();
        merge(&mut all, &json!({"finished": false, "quiet": {"on": true}}), "notify").unwrap();
        let n: Notify = serde_json::from_value(all.clone()).unwrap();
        assert!(!n.finished && n.permission && n.quiet.on && n.quiet.from_min == 22 * 60);
        assert_eq!(merge(&mut all, &json!({"quiet": {"onn": true}}), "notify").unwrap_err(), "there's no setting \"notify.quiet.onn\". notify.quiet has: from_min, on, to_min");
        assert!(merge(&mut all, &json!(false), "notify").unwrap_err().starts_with("notify changes with an object"));
        assert!(merge(&mut all, &json!({"quiet": null}), "notify").is_err());
    }

    #[test]
    fn a_change_says_when_and_one_carried_from_another_host_keeps_its_own_time() {
        let was = DaemonSettings::default();
        let mut next = was.clone();
        next.notify.as_mut().unwrap().sound = true;
        check(&was, &mut next, Some(&json!({"sound": true})), 70).unwrap();
        assert_eq!(next.notify.as_ref().unwrap().changed_ms, 70);
        let mut carried = was.clone();
        carried.notify.as_mut().unwrap().changed_ms = 30;
        check(&was, &mut carried, Some(&json!({"changed_ms": 30})), 70).unwrap();
        assert_eq!(carried.notify.as_ref().unwrap().changed_ms, 30);
        let mut late = was.clone();
        late.notify.as_mut().unwrap().quiet.to_min = 1440;
        assert!(check(&was, &mut late, None, 70).is_err());
    }
}
