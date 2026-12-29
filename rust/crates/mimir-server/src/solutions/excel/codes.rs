// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Excel's number format codes (`#,##0.00;[Red]-#,##0.00`) cut into what
//! they are made of, as nfp, the parser excelize uses, cuts them. Codes
//! people never write come apart in odd ways there; they do here too, so
//! that every cell reads the same.

use crate::solutions::cond::eq_fold;

/// What a piece of a format code is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    None,
    /// `_x`: a space as wide as x.
    Alignment,
    Color,
    Condition,
    /// `[$Rp-421]`: a currency's sign, a language, or both.
    CurrencyLanguage,
    DateTimes,
    DecimalPoint,
    /// The 16 of `# ?/16`.
    Denominator,
    /// `?`
    DigitalPlaceHolder,
    /// `[h]`: hours that go on past a day.
    ElapsedDateTimes,
    /// `E+`
    Exponential,
    /// The slash of a fraction.
    Fraction,
    General,
    /// `#`
    HashPlaceHolder,
    Literal,
    Percent,
    /// `*x`: x repeated to fill the column.
    RepeatsChar,
    /// `[DBNum1]`: digits written in another script.
    SwitchArgument,
    /// `@`
    TextPlaceHolder,
    ThousandsSeparator,
    Unknown,
    /// `0`
    ZeroPlaceHolder,
}

/// What a piece in brackets holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Currency(String),
    Language(String),
    /// Half of a condition (`[>100]`).
    Condition(String),
}

impl Part {
    fn text(&mut self) -> &mut String {
        match self {
            Part::Currency(s) | Part::Language(s) | Part::Condition(s) => s,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Token {
    pub kind: Kind,
    pub text: String,
    pub parts: Vec<Part>,
}

impl Token {
    fn of(kind: Kind, c: char) -> Token {
        Token {
            kind,
            text: c.into(),
            parts: Vec::new(),
        }
    }

    fn empty(kind: Kind) -> Token {
        Token {
            kind,
            ..Token::default()
        }
    }
}

/// Which values a section of the code is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum For {
    Positive,
    Negative,
    Zero,
    Text,
}

#[derive(Debug, PartialEq)]
pub struct Section {
    pub kind: For,
    pub items: Vec<Token>,
}

/// The sections of a code in the order they are written.
const SECTIONS: [For; 4] = [For::Positive, For::Negative, For::Zero, For::Text];

const DATE_LETTERS: &str = "ABDEGHMRSY";
const OPERATORS: [&str; 6] = ["<", "<=", ">", ">=", "<>", "="];
const COLORS: [&str; 8] = [
    "black", "blue", "cyan", "green", "magenta", "red", "white", "yellow",
];
/// Word's switches, which a code may name in brackets.
const SWITCHES: &str = "AIUEO ALPHABETIC ARABIC ARABICABJAD ARABICALPHA ARABICDASH BAHTTEXT \
    CARDTEXT CHINESENUM1 CHINESENUM2 CHINESENUM3 CHOSUNG CIRCLENUM DBCHAR DBNUM1 DBNUM2 DBNUM3 \
    DBNUM4 DOLLARTEXT GANADA GB1 GB2 GB3 GB4 HEBREW1 HEBREW2 HEX HINDIARABIC HINDICARDTEXT \
    HINDILETTER1 HINDILETTER2 IROHA KANJINUM1 KANJINUM2 KANJINUM3 ORDINAL ORDTEXT ROMAN SBCHAR \
    THAIARABIC THAICARDTEXT THAILETTER VIETCARDTEXT ZODIAC1 ZODIAC2 ZODIAC3";
/// The words for before and after noon a code may hold.
const HALF_DAYS: [&str; 3] = ["AM/PM", "A/P", "上午/下午"];
const GENERAL: &str = "General";

pub fn is_half_day(s: &str) -> bool {
    HALF_DAYS.iter().any(|h| eq_fold(h, s))
}

/// Whether `text` has the letter `upper`, in either case.
pub fn has_letter(text: &str, upper: char) -> bool {
    text.chars().any(|c| upper_of(c) == upper)
}

/// Go's `unicode.ToUpper`, as far as the letters of dates go: a long s is
/// an S too.
fn upper_of(c: char) -> char {
    match c {
        'ſ' => 'S',
        c => c.to_ascii_uppercase(),
    }
}

fn date_letter(c: char) -> bool {
    DATE_LETTERS.contains(upper_of(c))
}

/// The sections of a number format's code; none for a code excelize
/// doesn't take (more than four sections), and for an empty one.
pub fn parse(code: &str) -> Vec<Section> {
    let mut p = Parser {
        chars: code.trim().chars().collect(),
        ..Parser::default()
    };
    while p.at < p.chars.len() {
        if !p.step() {
            return Vec::new();
        }
    }
    let mut last = std::mem::take(&mut p.now);
    if !last.text.is_empty() {
        if last.kind == Kind::None {
            last.kind = Kind::Literal;
        }
        last.parts.clear();
        p.push(last);
    }
    p.sections
}

#[derive(Default)]
struct Parser {
    chars: Vec<char>,
    at: usize,
    in_bracket: bool,
    in_string: bool,
    /// The piece being read.
    now: Token,
    sections: Vec<Section>,
}

impl Parser {
    fn ahead(&self, n: usize) -> Option<char> {
        self.chars.get(self.at + n).copied()
    }

    /// The next letters when they are `word`, in any case.
    fn word(&self, word: &str) -> Option<String> {
        let next: String = self.chars.iter().skip(self.at).take(word.len()).collect();
        eq_fold(&next, word).then_some(next)
    }

    fn push(&mut self, t: Token) {
        if self.sections.is_empty() {
            self.sections.push(Section {
                kind: For::Positive,
                items: Vec::new(),
            });
        }
        if let Some(s) = self.sections.last_mut() {
            s.items.push(t);
        }
    }

    /// Adds a piece that carries what the one being read has in brackets.
    fn push_as(&mut self, kind: Kind, text: String) {
        let parts = self.now.parts.clone();
        self.push(Token { kind, text, parts });
    }

    /// Ends the piece being read.
    fn end(&mut self) {
        let t = std::mem::take(&mut self.now);
        self.push(t);
    }

    fn end_if_any(&mut self) {
        if self.now.kind != Kind::None {
            self.end();
        }
    }

    /// Ends the piece being read when it holds something, and forgets it.
    fn end_if_filled(&mut self) {
        if !self.now.text.is_empty() {
            self.end();
        }
    }

    /// Adds the letter to the piece being read.
    fn take(&mut self, c: char) {
        self.now.text.push(c);
        self.at += 1;
    }

    /// Reads one letter or a few; false when the code isn't one.
    fn step(&mut self) -> bool {
        let Some(c) = self.ahead(0) else {
            return true;
        };
        if self.in_bracket && self.bracket(c) {
            return true;
        }
        if !self.in_bracket && self.digits(c) {
            return true;
        }
        if c == ';' {
            return self.next_section();
        }
        if !self.sign(c) && !self.mark(c) && !self.word_or_placeholder(c) {
            self.letter(c);
        }
        true
    }

    /// What stands in brackets: a condition, a color, a currency, ...
    fn bracket(&mut self, c: char) -> bool {
        if self.now.kind == Kind::CurrencyLanguage && self.currency(c) {
            return true;
        }
        let operator = self.now.text.get(1..).filter(|o| OPERATORS.contains(o));
        if let Some(operator) = operator.filter(|_| c == '-' || c.is_ascii_digit()) {
            self.now = Token {
                kind: Kind::Condition,
                text: String::new(),
                parts: vec![
                    Part::Condition(operator.to_owned()),
                    Part::Condition(String::new()),
                ],
            };
            self.take(c);
            return true;
        }
        c == ']' && self.close()
    }

    /// The currency's sign and the language of `[$Rp-421]`.
    fn currency(&mut self, c: char) -> bool {
        let parts = &mut self.now.parts;
        if c != '-' && c != ']' {
            if parts.is_empty() {
                parts.push(Part::Currency(String::new()));
            }
            if let Some(p) = parts.last_mut() {
                p.text().push(c);
            }
        }
        if c == '-' && self.chars.get(self.at + 1) != Some(&']') {
            let named = match parts.first() {
                None => true,
                Some(Part::Language(_)) => false,
                Some(Part::Currency(s) | Part::Condition(s)) => !s.is_empty(),
            };
            match parts.last_mut() {
                Some(p) if !named => p.text().push(c),
                _ => parts.push(Part::Language(String::new())),
            }
        }
        if c == ',' {
            self.take(c);
        }
        c == ','
    }

    fn close(&mut self) -> bool {
        self.in_bracket = false;
        if self.now.kind == Kind::Condition && self.now.parts.len() == 2 {
            let mut t = std::mem::take(&mut self.now);
            let operand = std::mem::take(&mut t.text);
            for p in &mut t.parts {
                t.text.push_str(p.text());
            }
            t.text.push_str(&operand);
            if let Some(p) = t.parts.last_mut() {
                *p.text() = operand;
            }
            self.push(t);
            self.at += 1;
            return true;
        }
        self.now.text.push(']');
        let whole = self.now.text.as_bytes();
        let Some(inner) = whole.get(1..whole.len() - 1).filter(|i| !i.is_empty()) else {
            // Nothing in them: the bracket is a letter like any other.
            return false;
        };
        let inner = String::from_utf8_lossy(inner).into_owned();
        let mut t = std::mem::take(&mut self.now);
        if COLORS.iter().any(|c| eq_fold(c, &inner)) {
            t = Token::empty(Kind::Color);
            t.text = inner;
        } else if SWITCHES.split(' ').any(|s| eq_fold(s, &inner)) {
            t.kind = Kind::SwitchArgument;
            t.parts.clear();
        } else if t.kind != Kind::CurrencyLanguage {
            t.kind = if inner.chars().all(date_letter) {
                Kind::ElapsedDateTimes
            } else {
                Kind::Unknown
            };
            t.text = inner;
        }
        self.push(t);
        self.at += 1;
        true
    }

    /// Placeholders and the point between them.
    fn digits(&mut self, c: char) -> bool {
        match c {
            '0'..='9' => self.digit(c),
            '#' => {
                if !matches!(self.now.kind, Kind::None | Kind::HashPlaceHolder) {
                    if self.now.text == "." {
                        self.now.kind = Kind::DecimalPoint;
                    }
                    self.end();
                }
                self.now.kind = Kind::HashPlaceHolder;
                self.take(c);
            }
            '.' => self.point(c),
            _ => return false,
        }
        true
    }

    fn digit(&mut self, c: char) {
        match self.now.kind {
            Kind::ZeroPlaceHolder | Kind::Denominator => return self.take(c),
            Kind::Fraction => {
                self.end();
                self.now.kind = Kind::Denominator;
                return self.take(c);
            }
            _ => {}
        }
        if self.now.text.eq_ignore_ascii_case("b") {
            // b1 and b2 are Buddhist years; b with another digit is text.
            self.take(c);
            if matches!(c, '1' | '2') {
                self.end();
            } else {
                self.now.kind = Kind::Literal;
            }
            return;
        }
        self.end_if_any();
        self.now.kind = match c {
            '0' => Kind::ZeroPlaceHolder,
            _ => Kind::Literal,
        };
        self.take(c);
    }

    fn point(&mut self, c: char) {
        let before_digit = self.ahead(1).is_some_and(|c| c.is_ascii_digit());
        match self.now.kind {
            Kind::ZeroPlaceHolder | Kind::HashPlaceHolder => {
                return self.end_with(Kind::DecimalPoint, c);
            }
            Kind::DateTimes if !before_digit => return self.end_with(Kind::Literal, c),
            _ => {}
        }
        if !self.in_string {
            if before_digit {
                self.end_if_any();
            }
            self.now.kind = Kind::DecimalPoint;
        }
        self.take(c);
    }

    /// Ends the piece being read, and adds the letter as one of its own.
    fn end_with(&mut self, kind: Kind, c: char) {
        self.push(self.now.clone());
        self.alone(kind, c.into(), 1);
    }

    /// Adds a piece of its own that `letters` letters of the code write.
    fn alone(&mut self, kind: Kind, text: String, letters: usize) {
        self.push_as(kind, text);
        self.now = Token::default();
        self.at += letters;
    }

    /// The signs that stand for themselves.
    fn sign(&mut self, c: char) -> bool {
        if !"$-+(): ".contains(c) {
            return false;
        }
        if self.in_bracket {
            self.now.kind = Kind::CurrencyLanguage;
            self.take(c);
            return true;
        }
        match self.now.kind {
            Kind::DateTimes => return false,
            Kind::None => self.now.kind = Kind::Literal,
            Kind::Literal => {}
            _ => {
                self.end();
                self.now.kind = Kind::Literal;
            }
        }
        self.take(c);
        true
    }

    /// The marks that say how to read what follows or came before.
    fn mark(&mut self, c: char) -> bool {
        let next = || self.ahead(1).map(String::from).unwrap_or_default();
        match c {
            '_' => {
                if self.now.kind != Kind::None {
                    self.push(self.now.clone());
                }
                self.now.kind = Kind::Alignment;
                self.now.text = " ".into();
                self.at += 2;
            }
            '*' | '\\' => {
                let next = next();
                self.end_if_filled();
                let kind = match c {
                    '*' => Kind::RepeatsChar,
                    _ => Kind::Literal,
                };
                self.alone(kind, next, 2);
            }
            // Only after a date's letters: sign has taken the rest.
            '-' if self.ahead(1) == Some('-') => {
                self.end_if_any();
                self.now = Token::default();
                self.at += 1;
            }
            '-' | ' ' | ':' if self.now.kind == Kind::DateTimes => {
                self.end_with(Kind::Literal, c);
            }
            ',' => self.comma(c),
            '/' => match self.now.kind {
                Kind::DateTimes => self.end_with(Kind::Literal, c),
                Kind::DigitalPlaceHolder => {
                    self.end();
                    self.now.kind = Kind::Fraction;
                    self.take(c);
                }
                _ => return false,
            },
            '"' => self.quote(),
            '@' => self.text_place(c),
            '[' => {
                if !self.in_bracket {
                    self.end_if_any();
                }
                self.in_bracket = true;
                self.take(c);
            }
            '?' => {
                if self.now.kind != Kind::DigitalPlaceHolder {
                    self.end_if_any();
                }
                self.now.kind = Kind::DigitalPlaceHolder;
                self.take(c);
            }
            '%' => {
                self.end_if_any();
                self.now.kind = Kind::Percent;
                self.take(c);
            }
            _ => return false,
        }
        true
    }

    fn comma(&mut self, c: char) {
        match self.now.kind {
            Kind::ZeroPlaceHolder | Kind::HashPlaceHolder => {
                return self.end_with(Kind::ThousandsSeparator, c);
            }
            _ if self.in_string => {
                self.now.kind = Kind::Literal;
                return self.take(c);
            }
            Kind::Literal => {
                self.end();
                self.now.kind = Kind::ThousandsSeparator;
            }
            Kind::DateTimes => {
                self.end();
                self.now.kind = Kind::Literal;
            }
            Kind::None => self.now.kind = Kind::Literal,
            _ => {}
        }
        if self.ahead(1) != Some(c) {
            self.push_as(self.now.kind, c.into());
        }
        self.now = Token::default();
        self.at += 1;
    }

    fn quote(&mut self) {
        self.at += 1;
        if self.in_string {
            self.now.kind = Kind::Literal;
            self.end();
            self.in_string = false;
            return;
        }
        self.end_if_filled();
        self.in_string = true;
        self.now = Token::empty(Kind::Literal);
    }

    /// `@`, which makes its section the one for text.
    fn text_place(&mut self, c: char) {
        if self.sections.is_empty() {
            self.sections.push(Section {
                kind: For::Text,
                items: Vec::new(),
            });
        }
        if let Some(s) = self.sections.last_mut() {
            s.kind = For::Text;
        }
        if !self.in_bracket {
            self.end_if_any();
        }
        self.now = Token::of(Kind::TextPlaceHolder, c);
        self.at += 1;
    }

    fn next_section(&mut self) -> bool {
        self.end_if_any();
        self.now = Token::default();
        if self.sections.is_empty() {
            self.sections.push(Section {
                kind: For::Positive,
                items: Vec::new(),
            });
        }
        let Some(kind) = SECTIONS.get(self.sections.len()).copied() else {
            return false;
        };
        let items = Vec::new();
        self.sections.push(Section { kind, items });
        self.at += 1;
        true
    }

    /// `E+`, `AM/PM`, `A/P` and `General`.
    fn word_or_placeholder(&mut self, _: char) -> bool {
        if let Some(e) = self.word("E+") {
            self.end_if_any();
            self.now.kind = Kind::Exponential;
            self.now.text.push_str(&e);
            self.at += 2;
            return true;
        }
        for (word, kind) in [
            ("AM/PM", Kind::DateTimes),
            ("A/P", Kind::DateTimes),
            (GENERAL, Kind::General),
        ] {
            if let Some(found) = self.word(word) {
                self.alone(kind, found, word.len());
                return true;
            }
        }
        false
    }

    /// Any other letter: one of a date's, or text.
    fn letter(&mut self, c: char) {
        if !self.in_bracket && !self.in_string && self.plain_letter(c) {
            return;
        }
        self.take(c);
        if is_half_day(&self.now.text) {
            self.now.kind = Kind::DateTimes;
            self.end();
        }
    }

    fn plain_letter(&mut self, c: char) -> bool {
        if date_letter(c) {
            if is_half_day(&self.now.text) {
                self.now.kind = Kind::DateTimes;
                self.end();
            }
            let same = self.now.kind == Kind::DateTimes && self.now.text.contains(c);
            if !same {
                self.end_if_any();
            }
            self.now.kind = Kind::DateTimes;
            self.take(c);
            return true;
        }
        if self.now.text.chars().any(date_letter) {
            self.now.kind = Kind::DateTimes;
            self.end();
            self.now.kind = Kind::Literal;
            self.take(c);
            return true;
        }
        if self.ahead(1).is_some_and(date_letter) {
            self.now.kind = Kind::Literal;
            self.take(c);
            return true;
        }
        if c == '\'' {
            self.at += 1;
            return true;
        }
        if self.now.kind == Kind::ZeroPlaceHolder {
            self.end();
            return true;
        }
        self.now.kind = Kind::Literal;
        false
    }
}
