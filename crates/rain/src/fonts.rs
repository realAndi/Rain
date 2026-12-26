//! The fonts Rain brings along: JetBrains Mono, and the Nerd Font symbols
//! that prompts and file listings use for icons.

use std::{borrow::Cow, fs, path::Path};

use anyhow::{Context, Result};
use gpui::App;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSFontManager, NSFontTraitMask};
use objc2_core_foundation::CFURL;
use objc2_core_text::{CTFontManagerRegisterFontsForURL, CTFontManagerScope};
use objc2_foundation::{NSNumber, NSString};

const FONTS: [(&str, &[u8]); 5] = [
    ("JetBrainsMono-Regular.ttf", include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf")),
    ("JetBrainsMono-Bold.ttf", include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf")),
    ("JetBrainsMono-Italic.ttf", include_bytes!("../../../assets/fonts/JetBrainsMono-Italic.ttf")),
    ("JetBrainsMono-BoldItalic.ttf", include_bytes!("../../../assets/fonts/JetBrainsMono-BoldItalic.ttf")),
    (
        "SymbolsNerdFontMono-Regular.ttf",
        include_bytes!("../../../assets/fonts/SymbolsNerdFontMono-Regular.ttf"),
    ),
];

pub fn load(cache: &Path, cx: &App) {
    let fonts = FONTS.iter().map(|(_, bytes)| Cow::Borrowed(*bytes)).collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::error!("could not load the built-in fonts: {error}");
    }
    // macOS looks for fallback fonts by name among the ones it knows, which
    // doesn't include those loaded from memory.
    if let Err(error) = register(&cache.join("fonts")) {
        log::warn!("icons may be missing: {error:#}");
    }
}

fn register(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)?;
    for (name, bytes) in FONTS {
        let path = directory.join(name);
        if fs::metadata(&path).map_or(true, |meta| meta.len() != bytes.len() as u64) {
            fs::write(&path, bytes)?;
        }
        let url = CFURL::from_file_path(&path).context("the cache path isn't valid")?;
        // SAFETY: a null error pointer is allowed. Fails harmlessly if the
        // user has the same font installed.
        unsafe { CTFontManagerRegisterFontsForURL(&url, CTFontManagerScope::Process, std::ptr::null_mut()) };
    }
    Ok(())
}

/// Every font family on this Mac, and whether its characters all have the same
/// width. Those that do come first.
pub fn families() -> Vec<(String, bool)> {
    let Some(main_thread) = MainThreadMarker::new() else { return Vec::new() };
    let manager = NSFontManager::sharedFontManager(main_thread);
    let mut families: Vec<(String, bool)> = manager
        .availableFontFamilies()
        .iter()
        // Names with a dot are macOS's own and can't be asked for by name.
        .filter(|name| !name.to_string().starts_with('.'))
        .map(|name| (name.to_string(), is_fixed_width(&manager, &name)))
        .collect();
    families.sort_by_key(|(name, fixed)| (!fixed, name.to_lowercase()));
    families.dedup();
    families
}

fn is_fixed_width(manager: &NSFontManager, family: &NSString) -> bool {
    let Some(members) = manager.availableMembersOfFontFamily(family) else { return false };
    // Each member is its name, style, weight and traits.
    let traits =
        members.iter().next().filter(|member| member.count() > 3).map(|member| member.objectAtIndex(3));
    let traits = traits.and_then(|traits| traits.downcast::<NSNumber>().ok());
    traits.is_some_and(|traits| {
        NSFontTraitMask(traits.unsignedIntegerValue()).contains(NSFontTraitMask::FixedPitchFontMask)
    })
}
