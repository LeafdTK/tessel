use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

pub struct Icons;

const SLACK: (&str, &[u8]) = ("icons/slack.svg", include_bytes!("../assets/icons/slack.svg"));

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == SLACK.0 { Ok(Some(Cow::Borrowed(SLACK.1))) } else { gpui_kit::assets::AllAssets.load(path) }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = gpui_kit::assets::AllAssets.list(path)?;
        all.extend(SLACK.0.starts_with(path).then(|| SLACK.0.into()));
        Ok(all)
    }
}
