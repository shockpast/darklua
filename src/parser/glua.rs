use std::borrow::Cow;

#[derive(Debug, Default)]
pub(crate) struct SourceMap {
    offsets: Vec<(usize, usize)>,
}

impl SourceMap {
    pub(crate) fn original_offset(&self, offset: usize) -> usize {
        let index = self
            .offsets
            .partition_point(|&(parsed, _)| parsed <= offset);
        match index.checked_sub(1).map(|index| self.offsets[index]) {
            Some((parsed, original)) => original + offset - parsed,
            None => offset,
        }
    }
}

pub(crate) struct NormalizedSource<'a> {
    pub(crate) code: Cow<'a, str>,
    pub(crate) source_map: SourceMap,
}

struct Writer<'a> {
    source: &'a str,
    output: String,
    copied_until: usize,
    source_map: SourceMap,
    preserve_positions: bool,
}

impl Writer<'_> {
    fn mark(&mut self, original: usize) {
        if self.preserve_positions {
            self.source_map.offsets.push((self.output.len(), original));
        }
    }

    fn begin(&mut self, start: usize) {
        if self.copied_until == 0 {
            self.output.reserve(self.source.len());
        }
        self.output.push_str(&self.source[self.copied_until..start]);
        self.mark(start);
    }

    fn finish(&mut self, end: usize) {
        self.mark(end);
        self.copied_until = end;
    }

    fn operator(&mut self, start: usize, end: usize, spelling: &str) {
        self.begin(start);
        // Padding keeps operators separate from adjacent identifiers and numbers.
        self.output.push(' ');
        self.mark(start);
        self.output.push_str(spelling);
        self.mark(end);
        self.output.push(' ');
        self.finish(end);
    }

    fn comment(&mut self, start: usize, end: usize, body: &str, terminated: bool) {
        // Pick a long-bracket delimiter absent from the comment body.
        let mut level = 1;
        let mut cursor = 0;
        let bytes = body.as_bytes();
        while cursor < bytes.len() {
            if bytes[cursor] == b']' {
                let start = cursor;
                cursor += 1;
                while bytes.get(cursor) == Some(&b'=') {
                    cursor += 1;
                }
                if bytes.get(cursor) == Some(&b']') {
                    level = level.max(cursor - start);
                }
            } else {
                cursor += 1;
            }
        }
        self.begin(start);
        // Separate the comment from a preceding minus and adjacent tokens.
        self.output.push(' ');
        self.mark(start);
        self.output.push_str("--[");
        self.output.extend(std::iter::repeat_n('=', level));
        self.output.push('[');
        self.output.push_str(body);
        if terminated {
            self.output.push(']');
            self.output.extend(std::iter::repeat_n('=', level));
            self.output.push(']');
        }
        self.mark(end);
        self.output.push(' ');
        self.finish(end);
    }
}

/// Lower GLua spellings to the Lua/Luau tokens understood by full-moon.
/// Only rewritten regions allocate; retained tokens still reference the original source.
pub(crate) fn normalize(source: &str, preserve_positions: bool) -> NormalizedSource<'_> {
    let bytes = source.as_bytes();
    let mut writer = Writer {
        source,
        output: String::new(),
        copied_until: 0,
        source_map: SourceMap::default(),
        preserve_positions,
    };
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => {
                let quote = bytes[index];
                index += 1;
                while index < bytes.len() {
                    match bytes[index] {
                        b'\\' => index = (index + 2).min(bytes.len()),
                        byte if byte == quote => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            }
            b'[' => {
                index = long_bracket_end(bytes, index).unwrap_or(index + 1);
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index = long_bracket_end(bytes, index + 2)
                    .unwrap_or_else(|| line_end(bytes, index + 2));
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                let end = line_end(bytes, index + 2);
                // A long comment also handles CR-only line endings and //[[.
                writer.comment(index, end, &source[index + 2..end], true);
                index = end;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let body_start = index + 2;
                let body_end = bytes[body_start..]
                    .windows(2)
                    .position(|pair| pair == b"*/")
                    .map(|offset| body_start + offset);
                let body = &source[body_start..body_end.unwrap_or(bytes.len())];
                let end = body_end.map_or(bytes.len(), |end| end + 2);
                writer.comment(index, end, body, body_end.is_some());
                index = end;
            }
            b'&' if bytes.get(index + 1) == Some(&b'&') => {
                writer.operator(index, index + 2, "and");
                index += 2;
            }
            b'|' if bytes.get(index + 1) == Some(&b'|') => {
                writer.operator(index, index + 2, "or");
                index += 2;
            }
            b'!' => {
                let (length, spelling) = if bytes.get(index + 1) == Some(&b'=') {
                    (2, "~=")
                } else {
                    (1, "not")
                };
                writer.operator(index, index + length, spelling);
                index += length;
            }
            _ => index += 1,
        }
    }

    let code = if writer.copied_until == 0 {
        Cow::Borrowed(source)
    } else {
        writer.output.push_str(&source[writer.copied_until..]);
        Cow::Owned(writer.output)
    };
    NormalizedSource {
        code,
        source_map: writer.source_map,
    }
}

fn line_end(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|&byte| byte == b'\n' || byte == b'\r')
        .map_or(bytes.len(), |offset| start + offset)
}

fn long_bracket_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut opening_end = start + 1;
    while bytes.get(opening_end) == Some(&b'=') {
        opening_end += 1;
    }
    if bytes.get(opening_end) != Some(&b'[') {
        return None;
    }
    let level = opening_end - start - 1;
    let mut index = opening_end + 1;
    while index < bytes.len() {
        if bytes[index] == b']'
            && bytes.get(index + 1..index + 1 + level) == Some(&bytes[start + 1..opening_end])
            && bytes.get(index + 1 + level) == Some(&b']')
        {
            return Some(index + level + 2);
        }
        index += 1;
    }
    // Leave unterminated strings/comments intact for full-moon to diagnose.
    Some(bytes.len())
}

#[cfg(test)]
mod test {
    use crate::{
        generator::{LuaGenerator, TokenBasedLuaGenerator},
        LuaDialect, Parser,
    };

    fn parser() -> Parser {
        Parser::default().with_dialect(LuaDialect::Glua)
    }

    #[test]
    fn glua_operators_preserve_lua_precedence() {
        for (glua, lua) in [
            ("return a&&b||c", "return a and b or c"),
            ("return a||b&&c", "return a or b and c"),
            ("return !(a||b)&&c!=d", "return not (a or b) and c ~= d"),
            ("return !!a, a!=!b", "return not not a, a ~= not b"),
            ("return 1&&2||3", "return 1 and 2 or 3"),
            (
                "while active do if !ready then continue end run() end",
                "while active do if not ready then continue end run() end",
            ),
        ] {
            pretty_assertions::assert_eq!(
                parser().parse(glua).unwrap(),
                Parser::default().parse(lua).unwrap(),
                "{}",
                glua
            );
        }
    }

    #[test]
    fn glua_comments_are_not_integer_division() {
        for (glua, lua) in [
            ("return 10 // 3", "return 10"),
            ("//[[ not a block comment\nreturn true", "return true"),
            ("return true // ! && || ' \" at EOF", "return true"),
            ("// ignored\r\nreturn a&&b // ignored\r\n", "return a and b"),
            ("// ignored\rreturn true", "return true"),
            ("local a=1/* comment */return a", "local a=1 return a"),
            ("return a/* ]] ]=] ]==] && ||\n */&&b", "return a and b"),
            ("return a-/* comment */-b", "return a- -b"),
            ("return a-// comment\nb", "return a-b"),
            ("// ]=] ]] comment\nreturn true", "return true"),
            ("// only a comment", ""),
            ("/**/", ""),
            ("-- ! && ||\nreturn true", "return true"),
            ("--[==[ ! && || // ]==]\nreturn true", "return true"),
        ] {
            pretty_assertions::assert_eq!(
                parser().parse(glua).unwrap(),
                Parser::default().parse(lua).unwrap(),
                "{}",
                glua
            );
        }
    }

    #[test]
    fn glua_literals_are_not_rewritten() {
        let code = r#"return "https://example.test/&&||!=", 'it\'s // && || !', [==[// && || != /* text */]==]"#;
        pretty_assertions::assert_eq!(
            parser().parse(code).unwrap(),
            Parser::default().parse(code).unwrap()
        );
    }

    #[test]
    fn glua_retained_tokens_reference_original_source() {
        for code in [
            "local value=a&&b||!c\n//[[ comment\nreturn value!=false // end",
            "return a/* ]=] and ]] */&&b",
            "return a-/* comment */-b",
            "return a-// comment\nb",
            "local text='雪' // unicode\r\nreturn !ready||text!=''",
            "// comment only",
            "return 'escaped\\' // &&'||[=[ ! /* text */ ]=]",
        ] {
            let block = parser().preserve_tokens().parse(code).unwrap();
            let mut generator = TokenBasedLuaGenerator::new(code);
            generator.write_block(&block);
            pretty_assertions::assert_eq!(generator.into_string(), code);
        }
    }

    #[test]
    fn glua_unterminated_literals_and_comments_fail() {
        for code in [
            "return 'unterminated // &&",
            "return [=[unterminated // &&",
            "return true /* unterminated",
            "return a &&",
            "return a ||",
            "return !",
        ] {
            assert!(parser().parse(code).is_err(), "{}", code);
        }
    }

    #[test]
    fn luau_dialect_remains_distinct() {
        assert!(Parser::default().parse("return a&&b").is_err());
        assert!(Parser::default().parse("return a||b").is_err());
        assert!(Parser::default().parse("return !a").is_err());
        let expected: crate::nodes::Block = crate::nodes::ReturnStatement::one(
            crate::nodes::BinaryExpression::new(crate::nodes::BinaryOperator::DoubleSlash, 10, 3),
        )
        .into();
        pretty_assertions::assert_eq!(Parser::default().parse("return 10 // 3").unwrap(), expected);
    }
}
