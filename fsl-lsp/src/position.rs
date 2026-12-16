// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use ix_trace_rs::implements;
use lsp_types::{Position, PositionEncodingKind, Range as LspRange};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

impl Encoding {
    #[implements("FR-032-AC-6")]
    pub(crate) fn negotiate(client: &[PositionEncodingKind]) -> Self {
        client
            .iter()
            .find_map(|encoding| match encoding.as_str() {
                "utf-8" => Some(Self::Utf8),
                "utf-16" => Some(Self::Utf16),
                "utf-32" => Some(Self::Utf32),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub(crate) fn protocol(self) -> PositionEncodingKind {
        match self {
            Self::Utf8 => PositionEncodingKind::UTF8,
            Self::Utf16 => PositionEncodingKind::UTF16,
            Self::Utf32 => PositionEncodingKind::UTF32,
        }
    }

    fn width(self, scalar: char) -> usize {
        match self {
            Self::Utf8 => scalar.len_utf8(),
            Self::Utf16 => scalar.len_utf16(),
            Self::Utf32 => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum PositionError {
    #[error("Position names a line outside the document")]
    Line,
    #[error("Position falls inside a Unicode scalar or a CRLF line ending")]
    Boundary,
    #[error("Range ends before its start")]
    Reversed,
    #[error("Position does not fit the LSP coordinate type")]
    Size,
}

pub(crate) struct Positions<'a> {
    text: &'a str,
    lines: Vec<Range<usize>>,
    encoding: Encoding,
}

impl<'a> Positions<'a> {
    #[implements("FR-032-AC-6")]
    pub(crate) fn new(text: &'a str, encoding: Encoding) -> Self {
        let mut lines = Vec::new();
        let mut begin = 0;
        let mut bytes = text.bytes().enumerate().peekable();
        while let Some((index, byte)) = bytes.next() {
            match byte {
                b'\n' => {
                    lines.push(begin..index);
                    begin = index + 1;
                }
                b'\r' => {
                    lines.push(begin..index);
                    begin = index + 1;
                    if bytes.next_if(|(_, byte)| *byte == b'\n').is_some() {
                        begin += 1;
                    }
                }
                _ => {}
            }
        }
        lines.push(begin..text.len());
        Self {
            text,
            lines,
            encoding,
        }
    }

    #[implements("FR-032-AC-6")]
    pub(crate) fn offset(&self, position: Position) -> Result<usize, PositionError> {
        let line = usize::try_from(position.line).map_err(|_| PositionError::Size)?;
        let column = usize::try_from(position.character).map_err(|_| PositionError::Size)?;
        let span = self.lines.get(line).ok_or(PositionError::Line)?;
        let mut count = 0;
        for (offset, scalar) in self.text[span.clone()].char_indices() {
            if count == column {
                return Ok(span.start + offset);
            }
            count += self.encoding.width(scalar);
            if count > column {
                return Err(PositionError::Boundary);
            }
        }
        Ok(span.end)
    }

    #[implements("FR-032-AC-6")]
    pub(crate) fn position(&self, offset: usize) -> Result<Position, PositionError> {
        if !self.text.is_char_boundary(offset) {
            return Err(PositionError::Boundary);
        }
        let index = self.lines.partition_point(|span| span.start <= offset) - 1;
        let span = &self.lines[index];
        if offset > span.end {
            return Err(PositionError::Boundary);
        }
        let column: usize = self.text[span.start..offset]
            .chars()
            .map(|scalar| self.encoding.width(scalar))
            .sum();
        Ok(Position::new(
            u32::try_from(index).map_err(|_| PositionError::Size)?,
            u32::try_from(column).map_err(|_| PositionError::Size)?,
        ))
    }

    pub(crate) fn bytes(&self, range: LspRange) -> Result<Range<usize>, PositionError> {
        if range.end < range.start {
            return Err(PositionError::Reversed);
        }
        let start = self.offset(range.start)?;
        let end = self.offset(range.end)?;
        Ok(start..end)
    }

    pub(crate) fn range(&self, start: usize, end: usize) -> Result<LspRange, PositionError> {
        if end < start {
            return Err(PositionError::Reversed);
        }
        Ok(LspRange::new(self.position(start)?, self.position(end)?))
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;

    #[trace("FR-032-AC-6")]
    #[test]
    fn line_endings_and_unicode_round_trip_in_every_encoding() {
        let text = "Aé😀\r\nB\r終\n";
        for (encoding, after_bmp, after_astral) in [
            (Encoding::Utf8, 3, 7),
            (Encoding::Utf16, 2, 4),
            (Encoding::Utf32, 2, 3),
        ] {
            let index = Positions::new(text, encoding);
            for (byte, line, column) in [
                (3, 0, after_bmp),
                (7, 0, after_astral),
                (9, 1, 0),
                (11, 2, 0),
                (15, 3, 0),
            ] {
                let position = Position::new(line, column);
                assert_eq!(index.position(byte), Ok(position));
                assert_eq!(index.offset(position), Ok(byte));
            }
            assert_eq!(index.offset(Position::new(0, u32::MAX)), Ok(7));
            assert_eq!(index.offset(Position::new(4, 0)), Err(PositionError::Line));
            assert_eq!(index.position(8), Err(PositionError::Boundary));
            assert_eq!(index.position(4), Err(PositionError::Boundary));
        }
        let utf8 = Positions::new(text, Encoding::Utf8);
        let utf16 = Positions::new(text, Encoding::Utf16);
        assert_eq!(
            utf8.offset(Position::new(0, 2)),
            Err(PositionError::Boundary)
        );
        assert_eq!(
            utf16.offset(Position::new(0, 3)),
            Err(PositionError::Boundary)
        );
        assert_eq!(
            utf16.bytes(LspRange::new(Position::new(0, 10), Position::new(0, 9))),
            Err(PositionError::Reversed)
        );
    }
}
