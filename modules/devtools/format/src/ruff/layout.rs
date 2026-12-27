//! The layout, by the formatter of ruff.

use ruff_formatter::LineWidth;
use ruff_python_ast::{PySourceType, PythonVersion};
use ruff_python_formatter::{PyFormatOptions, QuoteStyle, format_module_source};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub line: u16,
    /// None keeps the quotes as they are.
    pub double_quotes: Option<bool>,
}

impl Default for Style {
    fn default() -> Self {
        Self { line: 100, double_quotes: Some(true) }
    }
}

/// # Errors
/// The text cannot be laid out.
pub fn layout(source: &str, style: Style) -> Result<String, String> {
    let width = LineWidth::try_from(style.line).map_err(|_| format!("line = {} is too large", style.line))?;
    let quotes = match style.double_quotes {
        Some(true) => QuoteStyle::Double,
        Some(false) => QuoteStyle::Single,
        None => QuoteStyle::Preserve,
    };
    // Line ends stay as the file has them: the most common kind of them.
    let windows = source.matches("\r\n").count() * 2 > source.matches('\n').count();
    let ending = if windows { ruff_formatter::printer::LineEnding::CarriageReturnLineFeed } else { ruff_formatter::printer::LineEnding::LineFeed };
    let options = PyFormatOptions::from_source_type(PySourceType::Python)
        .with_line_width(width)
        .with_quote_style(quotes)
        .with_line_ending(ending)
        .with_target_version(PythonVersion::PY315);
    let printed = format_module_source(source, options).map_err(|error| error.to_string())?;
    Ok(printed.into_code())
}
