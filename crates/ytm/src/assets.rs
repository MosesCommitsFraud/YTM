//! Icons the app uses on top of the ones gpui-kit's components bring.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    pub ExtraIcons,
    [
        SkipForward,
        SkipBack,
        House,
        Library,
        ListMusic,
        Volume2,
        Volume1,
        VolumeX,
        Repeat,
        Repeat1,
        Shuffle,
        Disc3,
        Music,
        LogIn,
        LogOut,
        Compass,
        ListPlus,
        ListEnd,
        Radio,
        MicVocal,
        Clock,
    ]
);

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
