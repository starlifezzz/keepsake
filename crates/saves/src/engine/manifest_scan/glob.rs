//! Matching one path component against the manifest's wildcard syntax.

/// One token of a path component pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    Char(char),
    AnyChar,
    Star,
    Class { negated: bool, ranges: Vec<(char, char)> },
}

/// One path component of a manifest path. Supports the glob syntax the
/// manifest uses (`*`, `?`, `[abc]`, `[a-z]`, `[!a-z]`); an unclosed `[` is a
/// literal character and `{...}` has no special meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NamePattern {
    tokens: Vec<Token>,
}

impl NamePattern {
    /// Parses wildcard syntax from manifest text.
    pub(super) fn parse(text: &str) -> Self {
        Self { tokens: parse_tokens(text) }
    }

    /// Whether the component is exactly `**`, matching any number of folders.
    pub(super) fn is_any_dirs(&self) -> bool {
        matches!(self.tokens.as_slice(), [Token::Star, Token::Star])
    }

    /// The component's text when it has no wildcard characters.
    pub(super) fn literal_text(&self) -> Option<String> {
        if self.tokens.iter().all(|token| matches!(token, Token::Char(_))) {
            Some(
                self.tokens
                    .iter()
                    .map(|token| match token {
                        Token::Char(c) => *c,
                        _ => unreachable!(),
                    })
                    .collect(),
            )
        } else {
            None
        }
    }

    /// Whether `name` matches the pattern. `case_insensitive` compares ASCII
    /// letters without case, as Windows and Wine folders do.
    pub(super) fn matches(&self, name: &str, case_insensitive: bool) -> bool {
        let chars: Vec<char> = name.chars().collect();
        let mut pi = 0;
        let mut ti = 0;
        // The last `*` seen and the text position to resume from on a mismatch.
        let mut star: Option<(usize, usize)> = None;
        while ti < chars.len() {
            let matched = match self.tokens.get(pi) {
                Some(Token::Star) => {
                    star = Some((pi, ti));
                    pi += 1;
                    continue;
                }
                Some(token) => token_matches(token, chars[ti], case_insensitive),
                None => false,
            };
            if matched {
                pi += 1;
                ti += 1;
            } else if let Some((star_pi, star_ti)) = star {
                let next = star_ti + 1;
                star = Some((star_pi, next));
                pi = star_pi + 1;
                ti = next;
            } else {
                return false;
            }
        }
        while matches!(self.tokens.get(pi), Some(Token::Star)) {
            pi += 1;
        }
        pi == self.tokens.len()
    }
}

fn token_matches(token: &Token, ch: char, case_insensitive: bool) -> bool {
    match token {
        Token::Char(expected) => char_eq(*expected, ch, case_insensitive),
        Token::AnyChar | Token::Star => true,
        Token::Class { negated, ranges } => {
            let hit = ranges.iter().any(|&(lo, hi)| char_in_range(ch, lo, hi, case_insensitive));
            hit != *negated
        }
    }
}

fn char_eq(a: char, b: char, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

fn char_in_range(ch: char, lo: char, hi: char, case_insensitive: bool) -> bool {
    if case_insensitive {
        let ch = ch.to_ascii_lowercase();
        let lo = lo.to_ascii_lowercase();
        let hi = hi.to_ascii_lowercase();
        (lo..=hi).contains(&ch)
    } else {
        (lo..=hi).contains(&ch)
    }
}

fn parse_tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                out.push(Token::Star);
                i += 1;
            }
            '?' => {
                out.push(Token::AnyChar);
                i += 1;
            }
            '[' => match parse_class(&chars, i) {
                Some((token, next)) => {
                    out.push(token);
                    i = next;
                }
                None => {
                    out.push(Token::Char('['));
                    i += 1;
                }
            },
            ch => {
                out.push(Token::Char(ch));
                i += 1;
            }
        }
    }
    out
}

/// Parses `[...]` at `open`; returns the class and the index after `]`.
fn parse_class(chars: &[char], open: usize) -> Option<(Token, usize)> {
    let mut i = open + 1;
    let negated = chars.get(i) == Some(&'!');
    if negated {
        i += 1;
    }
    let start = i;
    let close = chars.get(i..)?.iter().position(|ch| *ch == ']')? + i;
    if close == start {
        return None;
    }
    let content = &chars[start..close];
    let mut ranges = Vec::new();
    let mut j = 0;
    while j < content.len() {
        if j + 2 < content.len() && content[j + 1] == '-' {
            ranges.push((content[j], content[j + 2]));
            j += 3;
        } else {
            ranges.push((content[j], content[j]));
            j += 1;
        }
    }
    Some((Token::Class { negated, ranges }, close + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, name: &str) -> bool {
        NamePattern::parse(pattern).matches(name, false)
    }

    #[test]
    fn literals_stars_and_question_marks_match_one_component() {
        assert_eq!(NamePattern::parse("saves").literal_text().as_deref(), Some("saves"));
        assert!(matches("save.sav", "save.sav"));
        assert!(!matches("save.sav", "Save.sav"));
        assert!(matches("*.sav", "slot.sav"));
        assert!(matches("*.sav", ".sav"));
        assert!(!matches("*.sav", "slot.SAV"));
        assert!(matches("slot_?.sav", "slot_1.sav"));
        assert!(!matches("slot_?.sav", "slot_12.sav"));
        assert!(NamePattern::parse("*.sav").literal_text().is_none());
        assert!(NamePattern::parse("**").is_any_dirs());
        assert!(!NamePattern::parse("*").is_any_dirs());
        assert!(!NamePattern::parse("***").is_any_dirs());
    }

    #[test]
    fn character_classes_follow_glob_syntax_and_literal_text_is_escaped() {
        assert!(matches("save[0-3].dat", "save2.dat"));
        assert!(!matches("save[0-3].dat", "save7.dat"));
        assert!(matches("save[!0-3].dat", "save7.dat"));
        assert!(!matches("save[!0-3].dat", "save2.dat"));
        assert!(matches("profile[0,1,3].ojs", "profile1.ojs"));
        assert!(matches("save[x].txt", "savex.txt"));
        assert!(!matches("save[x].txt", "save[x].txt"), "brackets are a character class, as in the manifest's upstream glob");
        // Unclosed `[` is a literal.
        assert!(matches("save[1.txt", "save[1.txt"));
        // `{...}` has no special meaning.
        assert_eq!(NamePattern::parse("{name}").literal_text().as_deref(), Some("{name}"));
    }

    #[test]
    fn case_insensitive_matching_folds_ascii_letters() {
        assert!(NamePattern::parse("AppData").matches("appdata", true));
        assert!(!NamePattern::parse("AppData").matches("appdata", false));
        assert!(NamePattern::parse("[A-Z]*").matches("alice", true));
        assert!(!NamePattern::parse("[A-Z]*").matches("alice", false));
        assert!(NamePattern::parse("Save[!a-z]*").matches("Save_1", true));
    }

    #[test]
    fn stars_backtrack_without_missing_matches() {
        assert!(matches("*a*b", "xxaxxb"));
        assert!(!matches("*a*b", "xxaxxc"));
        assert!(matches("a*b*c", "abc"));
        assert!(matches("*", ""));
        assert!(matches("a*", "a"));
        assert!(!matches("a*", ""));
    }
}
