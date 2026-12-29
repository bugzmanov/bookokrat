//! Syntax highlighting for code blocks with an explicit language.

use std::{ops::Range, sync::LazyLock};

use crate::color_mode::{rgb_to_256color, supports_true_color};
use ratatui::style::Color;
use two_face::re_exports::syntect::{
    highlighting::{HighlightState, Highlighter, RangedHighlightIterator},
    parsing::{ParseState, ScopeStack, SyntaxSet},
};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

// Bound the cost of parsing minified files and entire chapters inside <pre>.
const MAX_LINE_BYTES: usize = 4 * 1024;
const MAX_BLOCK_BYTES: usize = 64 * 1024;
const NEWLINE_BYTES: usize = "\n".len();

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_no_newlines);
static THEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);
static DARK_HIGHLIGHTER: LazyLock<Highlighter> =
    LazyLock::new(|| Highlighter::new(THEMES.get(EmbeddedThemeName::OneHalfDark)));
static LIGHT_HIGHLIGHTER: LazyLock<Highlighter> =
    LazyLock::new(|| Highlighter::new(THEMES.get(EmbeddedThemeName::OneHalfLight)));

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HighlightedToken {
    /// UTF-8 byte offsets in the unwrapped line.
    pub range: Range<usize>,
    pub foreground: Color,
}

fn highlighter_for_background((r, g, b): (u8, u8, u8)) -> &'static Highlighter<'static> {
    // BT.601 luma coefficients scaled to keep the calculation in integers.
    const RED_WEIGHT: u32 = 299;
    const GREEN_WEIGHT: u32 = 587;
    const BLUE_WEIGHT: u32 = 114;
    const LUMA_SCALE: u32 = RED_WEIGHT + GREEN_WEIGHT + BLUE_WEIGHT;
    const MID_GRAY: u32 = 128;

    let luma = RED_WEIGHT * u32::from(r) + GREEN_WEIGHT * u32::from(g) + BLUE_WEIGHT * u32::from(b);
    if luma < MID_GRAY * LUMA_SCALE {
        &DARK_HIGHLIGHTER
    } else {
        &LIGHT_HIGHLIGHTER
    }
}

fn token_color(r: u8, g: u8, b: u8, true_color: bool) -> Color {
    if true_color {
        Color::Rgb(r, g, b)
    } else {
        Color::Indexed(rgb_to_256color(r, g, b))
    }
}

/// Highlight lines before wrapping so multiline tokens retain their color.
/// Returns `None` for missing or unknown labels, oversized blocks and parse errors.
pub(crate) fn highlight_block(
    lines: &[&str],
    language: Option<&str>,
    background: (u8, u8, u8),
) -> Option<Vec<Vec<HighlightedToken>>> {
    let language = language?.trim();
    let mut block_bytes = 0;
    for line in lines {
        block_bytes += line.len() + NEWLINE_BYTES;
        if line.len() > MAX_LINE_BYTES || block_bytes > MAX_BLOCK_BYTES {
            return None;
        }
    }
    let syntax = SYNTAXES.find_syntax_by_token(language)?;
    let true_color = supports_true_color();
    let highlighter = highlighter_for_background(background);
    let mut parser = ParseState::new(syntax);
    let mut state = HighlightState::new(highlighter, ScopeStack::new());
    let default_foreground = highlighter.get_default().foreground;
    let mut tokens = Vec::with_capacity(lines.len());
    for line in lines {
        let scope_changes = parser.parse_line(line, &SYNTAXES).ok()?;
        let line_tokens =
            RangedHighlightIterator::new(&mut state, &scope_changes, line, highlighter)
                .filter(|(style, text, _)| {
                    style.foreground != default_foreground && !text.trim().is_empty()
                })
                .map(|(style, _, range)| {
                    let color = style.foreground;
                    HighlightedToken {
                        range,
                        foreground: token_color(color.r, color.g, color.b, true_color),
                    }
                })
                .collect();
        tokens.push(line_tokens);
    }
    Some(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK_BACKGROUND: (u8, u8, u8) = (30, 35, 50);
    const LIGHT_BACKGROUND: (u8, u8, u8) = (240, 242, 245);

    #[test]
    fn token_color_respects_terminal_capability() {
        assert_eq!(token_color(255, 0, 0, true), Color::Rgb(255, 0, 0));
        assert_eq!(token_color(255, 0, 0, false), Color::Indexed(196));
    }

    #[test]
    fn matches_language_names_and_extensions() {
        let lines = ["def double(n):"];
        let by_name = highlight_block(&lines, Some(" PYTHON "), DARK_BACKGROUND).unwrap();
        let by_extension = highlight_block(&lines, Some("py"), DARK_BACKGROUND).unwrap();
        assert!(!by_name[0].is_empty());
        assert_eq!(by_name, by_extension);
    }

    #[test]
    fn preserves_offsets_and_comment_state_across_lines() {
        let lines = ["/* hello", "世界", "", "   ", "*/ int value = 1;"];
        let output = highlight_block(&lines, Some("c"), DARK_BACKGROUND).unwrap();
        assert_eq!(output.len(), lines.len());
        assert_eq!(output[1][0].range, 0.."世界".len());
        assert_eq!(output[1][0].foreground, output[0][0].foreground);
        assert!(output[2].is_empty());
        assert!(output[3].is_empty());
        assert!(
            output[4]
                .iter()
                .any(|span| &lines[4][span.range.clone()] == "int")
        );
        let isolated = highlight_block(&["int value = 1;"], Some("c"), DARK_BACKGROUND).unwrap();
        assert_ne!(isolated[0][0].foreground, output[0][0].foreground);
    }

    #[test]
    fn identifies_assembly_registers_and_opcodes_in_both_themes() {
        let lines = ["exchange:", "movq (%rdi), %rax", "movq %rsi, (%rdi)", "ret"];
        let dark = highlight_block(&lines, Some("asm"), DARK_BACKGROUND).unwrap();
        let light = highlight_block(&lines, Some("asm"), LIGHT_BACKGROUND).unwrap();
        for output in [&dark, &light] {
            assert_eq!(output.len(), lines.len());
            let instruction = &output[1];
            assert_eq!(&lines[1][instruction[0].range.clone()], "movq");
            assert!(
                instruction
                    .iter()
                    .any(|s| &lines[1][s.range.clone()] == "rax")
            );
            assert_eq!(output[3][0].range, 0..3);
        }
        assert_ne!(dark[1][0].foreground, light[1][0].foreground);
    }

    #[test]
    fn leaves_plain_text_and_unknown_or_excessive_input_alone() {
        let code = ["fn main() {", "    println!(\"hello\");", "}"];
        for hint in [
            None,
            Some(""),
            Some("programlisting"),
            Some("made-up-language"),
        ] {
            assert!(highlight_block(&code, hint, DARK_BACKGROUND).is_none());
        }
        let blank = highlight_block(&[""], Some("rs"), DARK_BACKGROUND).unwrap();
        assert!(blank[0].is_empty());

        let long_line = "x".repeat(MAX_LINE_BYTES + 1);
        let line = "return 1;";
        let bytes_per_line = line.len() + NEWLINE_BYTES;
        let large_block = vec![line; MAX_BLOCK_BYTES / bytes_per_line + 1];
        assert!(highlight_block(&[&long_line], Some("py"), DARK_BACKGROUND).is_none());
        assert!(highlight_block(&large_block, Some("rs"), DARK_BACKGROUND).is_none());
    }
}
