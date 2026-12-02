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
        ListStart,
        Radio,
        MicVocal,
        Clock,
        Download,
        X,
        CircleArrowUp,
        Link,
        AudioLines,
        Cable,
        Puzzle,
        Maximize2,
        FolderPlus,
        FolderInput,
        CircleUserRound,
        Pencil,
        Trash,
        Plus,
        Blend,
        ImagePlus,
        ImageMinus,
        Lock,
        Globe,
        EyeOff,
        Pin,
        PinOff,
        ArrowUp,
        ArrowDown,
    ]
);

/// The player buttons and the like heart, from Tabler Icons (MIT, see assets/icons/TABLER-LICENSE).
const APP_ICONS: &[(&str, &[u8])] = &[
    ("app/shuffle.svg", include_bytes!("../assets/icons/shuffle.svg")),
    ("app/repeat.svg", include_bytes!("../assets/icons/repeat.svg")),
    ("app/repeat-once.svg", include_bytes!("../assets/icons/repeat-once.svg")),
    ("app/skip-back.svg", include_bytes!("../assets/icons/skip-back.svg")),
    ("app/skip-forward.svg", include_bytes!("../assets/icons/skip-forward.svg")),
    ("app/play.svg", include_bytes!("../assets/icons/play.svg")),
    ("app/pause.svg", include_bytes!("../assets/icons/pause.svg")),
    ("app/heart.svg", include_bytes!("../assets/icons/heart.svg")),
    ("app/heart-filled.svg", include_bytes!("../assets/icons/heart-filled.svg")),
    // The outside of a rounded corner, laid over card corners (see `card_corners` in app.rs).
    ("app/corner.svg", include_bytes!("../assets/icons/corner.svg")),
    // One bar of the playing sign, which the GPU stretches (see `playing_bars_in` in app.rs).
    ("app/level-bar.svg", include_bytes!("../assets/icons/level-bar.svg")),
];

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = APP_ICONS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.extend(APP_ICONS.iter().filter(|(name, _)| name.starts_with(path)).map(|(name, _)| SharedString::from(*name)));
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
