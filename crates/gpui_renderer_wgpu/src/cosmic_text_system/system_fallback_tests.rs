use super::*;
use cosmic_text::fontdb::Database;
use gpui::{FontWeight, font, px};

const PLEX: &[u8] =
    include_bytes!("../../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
const LILEX: &[u8] = include_bytes!("../../../../assets/fonts/lilex/Lilex-Regular.ttf");
const HEBREW: &[u8] =
    include_bytes!("../../../gpui_visual_tests/fonts/noto/NotoSansHebrew-Regular.ttf");
/// Has a glyph for every character.
const TOFU: &[u8] = include_bytes!("../../../gpui_visual_tests/fonts/GpuiVisualTofu.ttf");

/// The place of the record of `table` in the table directory.
fn record_of(data: &[u8], table: &[u8; 4]) -> usize {
    let mut tags = data.windows(4);
    tags.position(|tag| tag == table).expect("no such table")
}

/// `data` with the field at `offset` of `table` set to `value`.
fn with_field(data: &[u8], table: &[u8; 4], offset: usize, value: u16) -> Vec<u8> {
    let record = record_of(data, table);
    let start = data[record + 8..record + 12].try_into().unwrap();
    let field = u32::from_be_bytes(start) as usize + offset;
    let mut data = data.to_vec();
    data[field..field + 2].copy_from_slice(&value.to_be_bytes());
    data
}

/// `data` with `family` as the name of its family, and as its PostScript name without spaces.
pub(super) fn with_family(data: &[u8], family: &str) -> Vec<u8> {
    let utf16 = |name: &str| {
        let bytes = name.encode_utf16().flat_map(u16::to_be_bytes);
        bytes.collect::<Vec<_>>()
    };
    let names = [(1, utf16(family)), (6, utf16(&family.replace(' ', "")))];
    let mut table = [0, 2, 30].map(u16::to_be_bytes).concat();
    let mut offset = 0;
    for (id, name) in &names {
        let len = name.len() as u16;
        let record = [3, 1, 0x409, *id, len, offset];
        table.extend(record.map(u16::to_be_bytes).concat());
        offset += len;
    }
    table.extend(names.into_iter().flat_map(|(_, name)| name));
    let mut data = data.to_vec();
    data.resize(data.len().next_multiple_of(4), 0);
    let record = record_of(&data, b"name");
    let location = [data.len(), table.len()].map(|field| (field as u32).to_be_bytes());
    data[record + 8..record + 16].copy_from_slice(&location.concat());
    data.extend(table);
    data
}

/// The families that draw the characters at `indices` of `text`.
fn families_at<const N: usize>(
    text_system: &CosmicTextSystem,
    text: &str,
    font: &Font,
    indices: [usize; N],
) -> [String; N] {
    let font_id = text_system.font_id(font).unwrap();
    let len = text.len();
    let layout = text_system.layout_line(text, px(14.), &[FontRun { len, font_id }]);
    let state = text_system.0.read();
    indices.map(|index| {
        let mut runs = layout.runs.iter();
        let run = runs.find(|run| run.glyphs.iter().any(|glyph| glyph.index == index));
        let face_id = state.loaded_font(run.unwrap().font_id).font.id();
        let face = state.font_system.db().face(face_id).unwrap();
        face.families[0].0.clone()
    })
}

#[test]
fn han_characters_use_the_font_of_the_locale() -> Result<()> {
    for (locale, canonical) in [
        ("ja-JP", "ja"),
        ("ja", "ja"),
        ("ko-KR", "ko"),
        ("zh-TW", "zh-TW"),
        ("zh-Hant-TW", "zh-TW"),
        ("zh-HK", "zh-HK"),
        ("zh-Hant-MO", "zh-HK"),
        ("zh-CN", "zh-CN"),
        ("zh-Hans-HK", "zh-CN"),
        ("en-US", "zh-CN"),
    ] {
        let mut system_db = Database::new();
        let han_family = |language| PlatformFallback.script_fallback(Script::Han, language)[0];
        for language in ["zh-CN", "ja", "ko", "zh-TW", "zh-HK"] {
            system_db.load_font_data(with_family(TOFU, han_family(language)));
        }
        let text_system = CosmicTextSystem::from_locale_and_system_db(
            locale.to_owned(),
            system_db,
            "IBM Plex Sans",
        );
        text_system.add_fonts(vec![Cow::Borrowed(PLEX)])?;
        let [family] = families_at(&text_system, "\u{76f4}", &font("IBM Plex Sans"), [0]);
        assert_eq!(family, han_family(canonical), "{locale}");
    }
    Ok(())
}

#[test]
fn semibold_text_keeps_the_fallback_families_of_regular_text() -> Result<()> {
    const SEMIBOLD: &[u8] =
        include_bytes!("../../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf");
    const DEVANAGARI: &[u8] =
        include_bytes!("../../../gpui_visual_tests/fonts/noto/NotoSansDevanagari-Regular.ttf");
    let font_of = |data, family, weight| with_field(&with_family(data, family), b"OS/2", 4, weight);
    let chinese = PlatformFallback.script_fallback(Script::Han, "zh-CN")[0];
    let common = PlatformFallback.common_fallback();
    let symbols = common[0];
    let emoji = common.iter().find(|name| name.contains("Emoji")).unwrap();
    let fonts = [
        font_of(TOFU, chinese, 400),
        font_of(TOFU, chinese, 700),
        font_of(TOFU, "Noto Serif CJK SC", 600),
        // Has the symbol U+0964, as the emoji font does.
        font_of(DEVANAGARI, symbols, 400),
        font_of(TOFU, emoji, 400),
    ];
    let mut system_db = Database::new();
    for font in &fonts {
        system_db.load_font_data(font.clone());
    }
    let with_system_fonts =
        CosmicTextSystem::from_locale_and_system_db("en-US".to_owned(), system_db, "IBM Plex Sans");
    let with_own_fonts = CosmicTextSystem::new_without_system_fonts("IBM Plex Sans");
    with_own_fonts.add_fonts(fonts.into_iter().map(Cow::Owned).collect())?;
    for text_system in [with_system_fonts, with_own_fonts] {
        text_system.add_fonts(vec![Cow::Borrowed(PLEX), Cow::Borrowed(SEMIBOLD)])?;
        for weight in [FontWeight::NORMAL, FontWeight::SEMIBOLD] {
            let font = Font {
                weight,
                ..font("IBM Plex Sans")
            };
            let families = families_at(
                &text_system,
                "a \u{76f4}\u{3002} \u{964}",
                &font,
                [0, 2, 5, 9],
            );
            let expected = ["IBM Plex Sans", chinese, chinese, symbols];
            assert_eq!(families, expected, "{weight:?}");
        }
    }
    Ok(())
}

#[test]
fn a_fallback_face_of_another_width_draws_what_the_nearest_lacks() -> Result<()> {
    let condensed = |data, family| with_field(&with_family(data, family), b"OS/2", 6, 3);
    let text_system = CosmicTextSystem::new_without_system_fonts("Narrow");
    text_system.add_fonts(vec![
        Cow::Owned(condensed(PLEX, "Narrow")),
        // Has no Hebrew letters.
        Cow::Owned(condensed(LILEX, "Fallback")),
        Cow::Owned(with_family(HEBREW, "Fallback")),
        // cosmic-text prefers this family for any letter that is still missing.
        Cow::Owned(with_family(TOFU, "DejaVu Sans")),
    ])?;
    let font = Font {
        fallbacks: Some(FontFallbacks::from_fonts(vec!["Fallback".into()])),
        ..font("Narrow")
    };
    let families = families_at(&text_system, "a\u{5d0}", &font, [0, 1]);
    assert_eq!(families, ["Narrow", "Fallback"]);
    Ok(())
}

#[test]
fn a_fallback_font_whose_file_is_gone_is_skipped() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("gpui-gone-font-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let mut system_db = Database::new();
    for family in ["First", "Second"] {
        let path = dir.join(family);
        std::fs::write(&path, with_family(HEBREW, family))?;
        system_db.load_font_file(path)?;
    }
    let text_system =
        CosmicTextSystem::from_locale_and_system_db("en-US".to_owned(), system_db, "IBM Plex Sans");
    text_system.add_fonts(vec![Cow::Borrowed(PLEX)])?;
    let font = font("IBM Plex Sans");
    // No font has this letter, and looking for it reads which letters each font has.
    families_at(&text_system, "\u{e01}", &font, [0]);
    std::fs::remove_file(dir.join("First"))?;
    let families = families_at(&text_system, "\u{5d0}", &font, [0]);
    std::fs::remove_dir_all(&dir)?;
    assert_eq!(families, ["Second"]);
    Ok(())
}
