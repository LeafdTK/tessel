use std::path::Path;
use tessel_proto::profile::Profile;

pub fn load(home: &Path) -> Profile {
    std::fs::read(home.join("profile.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(home: &Path, profile: &Profile) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::io::Write as _;
    let text = serde_json::to_vec_pretty(profile).map_err(|e| e.to_string())?;
    let tmp = home.join("profile.json.tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
    f.write_all(&text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, home.join("profile.json")).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_is_kept_private_and_reads_back_the_same() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        assert_eq!(load(home.path()), Profile::default());
        let p = Profile { about: "I run Orchard.".into(), ..Default::default() };
        save(home.path(), &p).unwrap();
        assert_eq!(load(home.path()), p);
        let mode = std::fs::metadata(home.path().join("profile.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "it can hold tokens for tool servers");
    }
}
