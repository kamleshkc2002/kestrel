//! Keyboard-first command ranking with bounded, portable providers.
//!
//! Learned ranking stores command identifiers and counts; query text stays out.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use kestrel_core::{CommandScriptConfiguration, MAX_COMMAND_USAGE_ENTRIES};
use kestrel_platform::snippets::LocalTime;
use unicode_normalization::UnicodeNormalization;

pub const FEATURE_ID: &str = "commands.bar";
const SUBSTRING_BONUS: i64 = 20;
const PREFIX_BONUS: i64 = 6;
/// An exact trigger leads every fuzzy match; pins still win over it.
const EXACT_TRIGGER_BONUS: i64 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CommandSource {
    Kestrel,
    Snippet,
    Application,
    AppAction,
    Window,
    Clipboard,
    Feature,
    File,
    Math,
    Units,
    Date,
    Url,
    Emoji,
    Script,
    Color,
}

impl CommandSource {
    pub const ALL: [CommandSource; 15] = [
        CommandSource::Kestrel,
        CommandSource::Snippet,
        CommandSource::Application,
        CommandSource::AppAction,
        CommandSource::Window,
        CommandSource::Clipboard,
        CommandSource::Feature,
        CommandSource::File,
        CommandSource::Math,
        CommandSource::Units,
        CommandSource::Date,
        CommandSource::Url,
        CommandSource::Emoji,
        CommandSource::Script,
        CommandSource::Color,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Kestrel => "Kestrel",
            Self::Snippet => "Snippet",
            Self::Application => "Application",
            Self::AppAction => "App action",
            Self::Window => "Window",
            Self::Clipboard => "Clipboard",
            Self::Feature => "Feature",
            Self::File => "File",
            Self::Math => "Math",
            Self::Units => "Units",
            Self::Date => "Date",
            Self::Url => "Link",
            Self::Emoji => "Emoji",
            Self::Script => "Script",
            Self::Color => "Color",
        }
    }
    pub const fn portable(self) -> bool {
        matches!(
            self,
            Self::Kestrel
                | Self::Snippet
                | Self::Math
                | Self::Units
                | Self::Date
                | Self::Url
                | Self::Emoji
                | Self::Color
                | Self::Feature
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandAction {
    Kestrel(String),
    InsertText(String),
    RunScript {
        index: usize,
    },
    OpenApplication {
        index: usize,
    },
    OpenApplicationAction {
        index: usize,
        action_id: String,
    },
    ActivateWindow(u64),
    CopyClipboardEntry {
        item_id: u64,
    },
    /// Opens the page that hosts a feature.
    OpenFeature {
        feature_id: String,
    },
    SetFeatureEnabled {
        feature_id: String,
        enabled: bool,
    },
    SetOutputPort {
        output_id: u32,
        port: String,
    },
    OpenFile(PathBuf),
    OpenUrl(String),
}

/// A command that discards or replaces something the user cares about.
///
/// Before the command runs, the bar names `action` and explains `effect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestructiveAction {
    pub action: String,
    pub effect: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandItem {
    /// Stable identifier used for pins and usage counts.
    pub id: String,
    pub source: CommandSource,
    pub title: String,
    pub subtitle: String,
    pub keywords: Vec<String>,
    /// Unique snippet code, such as `;addr`; an exact query ranks it first.
    pub trigger: Option<String>,
    pub action: CommandAction,
    pub swatch: Option<[u8; 3]>,
    /// Set when the bar must ask before the action runs.
    pub destructive: Option<DestructiveAction>,
}

impl CommandItem {
    pub fn new(
        id: impl Into<String>,
        source: CommandSource,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        action: CommandAction,
    ) -> Self {
        Self {
            id: id.into(),
            source,
            title: title.into(),
            subtitle: subtitle.into(),
            keywords: Vec::new(),
            trigger: None,
            action,
            swatch: None,
            destructive: None,
        }
    }

    pub fn with_swatch(mut self, rgb: [u8; 3]) -> Self {
        self.swatch = Some(rgb);
        self
    }

    /// Marks the command as destructive and gives the confirmation its text.
    pub fn with_destructive(
        mut self,
        action: impl Into<String>,
        effect: impl Into<String>,
    ) -> Self {
        self.destructive = Some(DestructiveAction {
            action: action.into(),
            effect: effect.into(),
        });
        self
    }

    pub fn with_keywords(mut self, keywords: impl IntoIterator<Item = &'static str>) -> Self {
        self.keywords = keywords.into_iter().map(str::to_owned).collect();
        self
    }

    pub fn with_trigger(mut self, trigger: Option<String>) -> Self {
        self.trigger = trigger;
        self
    }

    /// A trigger matches as an alias, so a prefix of its code finds the item.
    fn trigger_score(&self, needle: &str) -> Option<i64> {
        self.trigger
            .as_deref()
            .and_then(|trigger| fuzzy_score(needle, trigger))
    }

    fn score(&self, needle: &str) -> Option<(i64, &'static str)> {
        let mut best: Option<(i64, &'static str)> =
            fuzzy_score(needle, &self.title).map(|score| (score, "title"));
        for keyword in &self.keywords {
            if let Some(score) = fuzzy_score(needle, keyword) {
                if best.is_none_or(|(current, _)| score > current) {
                    best = Some((score, "alias"));
                }
            }
        }
        if let Some(score) = self.trigger_score(needle) {
            if best.is_none_or(|(current, _)| score > current) {
                best = Some((score, "trigger"));
            }
        }
        // A match inside the subtitle is weaker than a title or alias match.
        if let Some(score) = fuzzy_score(needle, &self.subtitle) {
            let adjusted = score - 10;
            if best.is_none_or(|(current, _)| adjusted > current) {
                best = Some((adjusted, "detail"));
            }
        }
        best
    }
}

/// The Return or keypad Enter key whose presses the bar tracks for repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKey {
    Return,
    KeypadEnter,
}

/// One input on the command bar, fed to [`ConfirmationState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationInput<'a> {
    /// Return or keypad Enter was pressed while `id` was selected.
    KeyPressed {
        key: ConfirmKey,
        id: Option<&'a str>,
        destructive: Option<&'a DestructiveAction>,
    },
    /// Return or keypad Enter was released.
    KeyReleased(ConfirmKey),
    /// A result was activated with the pointer.
    Activated {
        id: &'a str,
        destructive: Option<&'a DestructiveAction>,
    },
    /// The confirm control was clicked.
    ConfirmClicked,
    /// The cancel control was clicked.
    CancelClicked,
    Escape,
    /// The search query changed.
    QueryChanged,
    /// The bar lost focus.
    FocusLost,
    /// The bar closed.
    Closed,
}

/// What the bar does in response to one input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationOutcome {
    /// The input changed nothing; a key press that produced this is consumed.
    Ignored,
    /// Not the confirmation state's to handle; the bar proceeds as usual.
    PassThrough,
    /// Runs this result immediately.
    Run(String),
    /// Asks before running this result.
    Ask {
        id: String,
        destructive: DestructiveAction,
    },
    /// Closes an open confirmation without running anything.
    Cancelled,
}

/// The bar's confirmation state: whether a destructive result waits for a
/// fresh press, and whether each confirm key is still held down.
///
/// GTK has no repeat flag on key events, so a press seen while the same key is
/// still down is a repeat. The press that opens a confirmation is therefore
/// held until its release arrives; only a later fresh press runs the action.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ConfirmationState {
    /// The result whose confirmation is open.
    confirming: Option<String>,
    return_down: bool,
    keypad_enter_down: bool,
}

impl ConfirmationState {
    pub fn is_confirming(&self) -> bool {
        self.confirming.is_some()
    }

    pub fn feed(&mut self, input: ConfirmationInput<'_>) -> ConfirmationOutcome {
        match input {
            ConfirmationInput::KeyPressed {
                key,
                id,
                destructive,
            } => {
                let down = self.key_down(key);
                if self.confirming.is_some() {
                    if down {
                        return ConfirmationOutcome::Ignored;
                    }
                    self.set_key_down(key, true);
                    let id = self
                        .confirming
                        .take()
                        .expect("a confirming result is stored");
                    return ConfirmationOutcome::Run(id);
                }
                // A destructive action entered by a held key waits for a release.
                if destructive.is_some() && down {
                    return ConfirmationOutcome::Ignored;
                }
                self.set_key_down(key, true);
                match (id, destructive) {
                    (Some(id), Some(destructive)) => {
                        self.confirming = Some(id.to_owned());
                        ConfirmationOutcome::Ask {
                            id: id.to_owned(),
                            destructive: destructive.clone(),
                        }
                    }
                    (Some(id), None) => ConfirmationOutcome::Run(id.to_owned()),
                    (None, _) => ConfirmationOutcome::Ignored,
                }
            }
            ConfirmationInput::KeyReleased(key) => {
                self.set_key_down(key, false);
                ConfirmationOutcome::Ignored
            }
            ConfirmationInput::Activated { id, destructive } => {
                if self.confirming.is_some() {
                    return ConfirmationOutcome::Ignored;
                }
                match destructive {
                    Some(destructive) => {
                        self.confirming = Some(id.to_owned());
                        ConfirmationOutcome::Ask {
                            id: id.to_owned(),
                            destructive: destructive.clone(),
                        }
                    }
                    None => ConfirmationOutcome::Run(id.to_owned()),
                }
            }
            ConfirmationInput::ConfirmClicked => self
                .confirming
                .take()
                .map_or(ConfirmationOutcome::Ignored, ConfirmationOutcome::Run),
            ConfirmationInput::CancelClicked | ConfirmationInput::QueryChanged => {
                if self.confirming.take().is_some() {
                    ConfirmationOutcome::Cancelled
                } else {
                    ConfirmationOutcome::Ignored
                }
            }
            ConfirmationInput::Escape => {
                if self.confirming.take().is_some() {
                    ConfirmationOutcome::Cancelled
                } else {
                    ConfirmationOutcome::PassThrough
                }
            }
            ConfirmationInput::FocusLost | ConfirmationInput::Closed => {
                self.return_down = false;
                self.keypad_enter_down = false;
                if self.confirming.take().is_some() {
                    ConfirmationOutcome::Cancelled
                } else {
                    ConfirmationOutcome::Ignored
                }
            }
        }
    }

    fn key_down(&self, key: ConfirmKey) -> bool {
        match key {
            ConfirmKey::Return => self.return_down,
            ConfirmKey::KeypadEnter => self.keypad_enter_down,
        }
    }

    fn set_key_down(&mut self, key: ConfirmKey, down: bool) {
        match key {
            ConfirmKey::Return => self.return_down = down,
            ConfirmKey::KeypadEnter => self.keypad_enter_down = down,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub item: CommandItem,
    pub score: i64,
    pub pinned: bool,
    pub usage: u32,
    pub matched_on: &'static str,
}

pub fn fuzzy_score(needle: &str, haystack: &str) -> Option<i64> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Some(0);
    }
    let needle_lower = needle.to_lowercase();
    let haystack_lower = haystack.to_lowercase();
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let haystack_chars: Vec<char> = haystack_lower.chars().collect();
    if needle_chars.len() > haystack_chars.len() {
        return None;
    }

    let mut score: i64 = 0;
    let mut needle_index = 0usize;
    let mut previous_haystack: Option<usize> = None;
    let mut contiguous = true;
    let original: Vec<char> = haystack.chars().collect();
    let needle_original: Vec<char> = needle.chars().collect();

    for (index, character) in haystack_chars.iter().enumerate() {
        if needle_index >= needle_chars.len() {
            break;
        }
        if *character != needle_chars[needle_index] {
            continue;
        }
        let mut bonus = 1i64;
        if previous_haystack == Some(index.saturating_sub(1)) {
            bonus += 4;
        } else if previous_haystack.is_some() {
            contiguous = false;
        }
        let is_word_start = index == 0
            || !haystack_chars[index - 1].is_alphanumeric()
            || (original
                .get(index)
                .is_some_and(|character| character.is_uppercase())
                && original
                    .get(index.saturating_sub(1))
                    .is_some_and(|previous| previous.is_lowercase()));
        if is_word_start {
            bonus += 8;
        }
        if original.get(index) == needle_original.get(needle_index) {
            bonus += 2;
        }
        score += bonus;
        previous_haystack = Some(index);
        needle_index += 1;
    }

    if needle_index != needle_chars.len() {
        return None;
    }
    if contiguous {
        // Contiguous matches outrank scattered matches.
        score += SUBSTRING_BONUS;
    }
    if previous_haystack == Some(0) {
        score += PREFIX_BONUS;
    }
    score -= (haystack_chars.len() / 8) as i64;
    Some(score)
}

/// Learned ranking stores identifiers and use counts; query text stays out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandRanking {
    pins: BTreeSet<String>,
    usage: BTreeMap<String, u32>,
}

impl CommandRanking {
    pub const EMPTY: Self = Self {
        pins: BTreeSet::new(),
        usage: BTreeMap::new(),
    };

    pub fn record_use(&mut self, id: &str) -> u32 {
        if let Some(count) = self.usage.get_mut(id) {
            *count = count.saturating_add(1);
            return *count;
        }
        if self.usage.len() >= MAX_COMMAND_USAGE_ENTRIES {
            // Keep learned state bounded by evicting the least-used entry.
            if let Some(evicted) = self
                .usage
                .iter()
                .min_by_key(|(candidate, count)| (**count, (*candidate).clone()))
                .map(|(candidate, _)| candidate.clone())
            {
                self.usage.remove(&evicted);
            }
        }
        self.usage.insert(id.to_string(), 1);
        1
    }

    pub fn usage(&self, id: &str) -> u32 {
        self.usage.get(id).copied().unwrap_or(0)
    }

    pub fn set_pinned(&mut self, id: &str, pinned: bool) {
        if pinned {
            self.pins.insert(id.to_string());
        } else {
            self.pins.remove(id);
        }
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.pins.contains(id)
    }

    pub fn entries(&self) -> Vec<(String, u32)> {
        self.usage
            .iter()
            .map(|(id, count)| (id.clone(), *count))
            .collect()
    }

    pub fn pinned_entries(&self) -> Vec<String> {
        self.pins.iter().cloned().collect()
    }

    pub fn reset(&mut self) {
        self.pins.clear();
        self.usage.clear();
    }

    pub fn from_parts(
        pins: impl IntoIterator<Item = String>,
        usage: impl IntoIterator<Item = (String, u32)>,
    ) -> Self {
        Self {
            pins: pins.into_iter().take(MAX_COMMAND_USAGE_ENTRIES).collect(),
            usage: usage.into_iter().take(MAX_COMMAND_USAGE_ENTRIES).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnitConversion {
    pub value: f64,
    pub from_unit: String,
    pub converted: f64,
    pub to_unit: String,
}

/// Evaluates bounded arithmetic expressions with `+ - * / % ^`, parentheses, and signs.
pub fn evaluate_math(expression: &str) -> Option<f64> {
    let expression = expression.trim();
    if expression.is_empty() || !expression.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let normalized = normalize_numbers(expression)?;
    if !normalized
        .chars()
        .all(|c| c.is_ascii_digit() || "+-*/%^(). ".contains(c))
    {
        return None;
    }
    let mut parser = MathParser {
        chars: normalized.chars().collect(),
        position: 0,
    };
    let value = parser.parse_expression()?;
    parser.skip_spaces();
    if parser.position != parser.chars.len() || !value.is_finite() {
        return None;
    }
    Some(value)
}

fn normalize_numbers(expression: &str) -> Option<String> {
    let chars: Vec<char> = expression.chars().collect();
    let mut output = String::with_capacity(expression.len());
    let mut position = 0;
    while position < chars.len() {
        if !chars[position].is_ascii_digit() {
            output.push(chars[position]);
            position += 1;
            continue;
        }
        let start = position;
        while position < chars.len() && chars[position].is_ascii_digit() {
            position += 1;
        }
        let first_len = position - start;
        let mut digits: String = chars[start..position].iter().collect();
        loop {
            if chars.get(position) == Some(&' ') {
                let mut after_space = position;
                while chars.get(after_space) == Some(&' ') {
                    after_space += 1;
                }
                if !chars
                    .get(after_space)
                    .is_some_and(|character| character.is_ascii_digit())
                {
                    position = after_space;
                    break;
                }
                let group_start = after_space;
                while chars
                    .get(after_space)
                    .is_some_and(|character| character.is_ascii_digit())
                {
                    after_space += 1;
                }
                if first_len > 3 || after_space - group_start != 3 {
                    return None;
                }
                digits.extend(chars[group_start..after_space].iter());
                position = after_space;
                continue;
            }
            let Some(separator) = chars.get(position).copied() else {
                break;
            };
            if !matches!(separator, ',' | '.' | '\'') {
                break;
            }
            position += 1;
            let group_start = position;
            while chars
                .get(position)
                .is_some_and(|character| character.is_ascii_digit())
            {
                position += 1;
            }
            let group_len = position - group_start;
            if group_len == 0 {
                return None;
            }
            if separator == '\'' {
                if first_len > 3 || group_len != 3 {
                    return None;
                }
                digits.extend(chars[group_start..position].iter());
                continue;
            }
            digits.push('.');
            digits.extend(chars[group_start..position].iter());
            break;
        }
        output.push_str(&digits);
        if chars
            .get(position)
            .is_some_and(|character| character.is_ascii_digit())
        {
            return None;
        }
    }
    Some(output)
}

struct MathParser {
    chars: Vec<char>,
    position: usize,
}

impl MathParser {
    fn skip_spaces(&mut self) {
        while self
            .chars
            .get(self.position)
            .is_some_and(|character| *character == ' ')
        {
            self.position += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_spaces();
        self.chars.get(self.position).copied()
    }

    fn parse_expression(&mut self) -> Option<f64> {
        let mut value = self.parse_term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.position += 1;
                    value += self.parse_term()?;
                }
                Some('-') => {
                    self.position += 1;
                    value -= self.parse_term()?;
                }
                _ => return Some(value),
            }
        }
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut value = self.parse_power()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.position += 1;
                    value *= self.parse_power()?;
                }
                Some('/') => {
                    self.position += 1;
                    let divisor = self.parse_power()?;
                    if divisor == 0.0 {
                        return None;
                    }
                    value /= divisor;
                }
                Some('%') => {
                    self.position += 1;
                    let divisor = self.parse_power()?;
                    if divisor == 0.0 {
                        return None;
                    }
                    value %= divisor;
                }
                _ => return Some(value),
            }
        }
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Some('^') {
            self.position += 1;
            let exponent = self.parse_power()?;
            return Some(base.powf(exponent));
        }
        Some(base)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some('-') => {
                self.position += 1;
                Some(-self.parse_unary()?)
            }
            Some('+') => {
                self.position += 1;
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        // Thousands separators are accepted when they group digits.
        let mut digits = String::new();
        let mut seen_separator = false;
        while let Some(character) = self.chars.get(self.position).copied() {
            if character.is_ascii_digit() {
                digits.push(character);
                self.position += 1;
            } else if character == ',' && !seen_separator && !digits.is_empty() {
                seen_separator = true;
                self.position += 1;
            } else if character == '.' {
                digits.push(character);
                self.position += 1;
                break;
            } else {
                break;
            }
        }
        while let Some(character) = self.chars.get(self.position).copied() {
            if character.is_ascii_digit() {
                digits.push(character);
                self.position += 1;
            } else {
                break;
            }
        }
        if !digits.is_empty() {
            return digits.parse::<f64>().ok();
        }
        if self.peek() == Some('(') {
            self.position += 1;
            let value = self.parse_expression()?;
            if self.peek() != Some(')') {
                return None;
            }
            self.position += 1;
            return Some(value);
        }
        None
    }
}

/// Each unit's abbreviation, family, size in the family's base unit, and the
/// other words that name it.
const UNIT_TABLE: &[(&str, &str, f64, &[&str])] = &[
    (
        "mm",
        "length",
        0.001,
        &["millimeter", "millimeters", "millimetre", "millimetres"],
    ),
    (
        "cm",
        "length",
        0.01,
        &["centimeter", "centimeters", "centimetre", "centimetres"],
    ),
    ("m", "length", 1.0, &["meter", "meters", "metre", "metres"]),
    (
        "km",
        "length",
        1000.0,
        &["kilometer", "kilometers", "kilometre", "kilometres"],
    ),
    ("in", "length", 0.0254, &["inch", "inches"]),
    ("ft", "length", 0.3048, &["foot", "feet"]),
    ("yd", "length", 0.9144, &["yard", "yards"]),
    ("mi", "length", 1609.344, &["mile", "miles"]),
    ("mg", "mass", 0.001, &["milligram", "milligrams"]),
    ("g", "mass", 1.0, &["gram", "grams"]),
    (
        "kg",
        "mass",
        1000.0,
        &["kilogram", "kilograms", "kilo", "kilos"],
    ),
    ("oz", "mass", 28.349523125, &["ounce", "ounces"]),
    ("lb", "mass", 453.59237, &["lbs", "pound", "pounds"]),
    (
        "ml",
        "volume",
        0.001,
        &["milliliter", "milliliters", "millilitre", "millilitres"],
    ),
    ("l", "volume", 1.0, &["liter", "liters", "litre", "litres"]),
    ("gal", "volume", 3.785411784, &["gallon", "gallons"]),
    // The US fluid ounce; the copyable answer says so (see `unit_display_name`).
    (
        "floz",
        "volume",
        0.0295735295625,
        &[
            "fluid ounce",
            "fluid ounces",
            "fluid oz",
            "fl oz",
            "fl ounces",
            "us fluid ounce",
            "us fluid ounces",
            "us fl oz",
        ],
    ),
    // Decimal and binary byte units are distinct.
    ("b", "data", 1.0, &["byte", "bytes"]),
    ("kb", "data", 1000.0, &["kilobyte", "kilobytes"]),
    ("mb", "data", 1_000_000.0, &["megabyte", "megabytes"]),
    ("gb", "data", 1_000_000_000.0, &["gigabyte", "gigabytes"]),
    ("kib", "data", 1024.0, &["kibibyte", "kibibytes"]),
    ("mib", "data", 1_048_576.0, &["mebibyte", "mebibytes"]),
    ("gib", "data", 1_073_741_824.0, &["gibibyte", "gibibytes"]),
    ("s", "time", 1.0, &["sec", "secs", "second", "seconds"]),
    ("min", "time", 60.0, &["mins", "minute", "minutes"]),
    ("h", "time", 3600.0, &["hr", "hrs", "hour", "hours"]),
    ("day", "time", 86_400.0, &["d", "days"]),
    ("kmh", "speed", 0.2777777777777778, &["km/h", "kph"]),
    ("mph", "speed", 0.44704, &[]),
];

/// Temperature units by abbreviation and the other words that name them;
/// their conversion is affine, so they stay out of `UNIT_TABLE`.
const TEMPERATURE_UNITS: &[(&str, &[&str])] = &[
    ("c", &["°c", "celsius"]),
    ("f", &["°f", "fahrenheit"]),
    ("k", &["kelvin"]),
];

/// Converts a quantity to another unit of its family, written as
/// `<number> <unit> <to|in|as> <unit>` with the first unit optionally right
/// after the number (`5kg in lb`). Units go by abbreviation, full name, or
/// plural, in American or British spelling, and may be two words
/// (`8 fl oz to ml`, `8 fluid ounces to ml`). Accented spellings are folded
/// to plain letters first (`kilomètres`). Every connector position is tried,
/// so `12 in in cm` converts inches; a query with no valid parse, or with
/// more than one distinct parse, produces no answer, and conversions
/// between different families are refused by `convert_value`.
pub fn convert_units(query: &str) -> Option<UnitConversion> {
    let lowered = query.trim().to_lowercase();
    // Folding allocates, so skip it for the usual all-ASCII query.
    let folded = if lowered.is_ascii() {
        lowered
    } else {
        fold_accents(&lowered)
    };
    let tokens: Vec<&str> = folded.split_whitespace().collect();
    if tokens.len() < 3 {
        return None;
    }
    let mut conversions: Vec<UnitConversion> = Vec::new();
    for connector in 1..tokens.len() - 1 {
        if !matches!(tokens[connector], "to" | "in" | "as") {
            continue;
        }
        let right = &tokens[connector + 1..];
        if right.len() > 3 {
            continue;
        }
        let Some(to_unit) = canonical_unit(&right.join(" ")) else {
            continue;
        };
        for (value, from_phrase) in left_quantities(&tokens[..connector]) {
            let Some(from_unit) = canonical_unit(&from_phrase) else {
                continue;
            };
            let Some(converted) = convert_value(value, from_unit, to_unit) else {
                continue;
            };
            let conversion = UnitConversion {
                value,
                from_unit: from_unit.to_string(),
                converted,
                to_unit: to_unit.to_string(),
            };
            if !conversions.contains(&conversion) {
                conversions.push(conversion);
            }
        }
    }
    // Distinct parses mean the words were ambiguous; offer no answer.
    if conversions.len() == 1 {
        conversions.pop()
    } else {
        None
    }
}

/// Folds accented letters to plain ones (`kilomètres` to `kilometres`) by
/// canonical decomposition, dropping the combining marks. That treats
/// precomposed and decomposed spellings alike for every letter.
fn fold_accents(input: &str) -> String {
    input
        .chars()
        .nfd()
        .filter(|character| !unicode_normalization::char::is_combining_mark(*character))
        .collect()
}

fn parse_unit_number(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    let value: f64 = text.replace(',', "").parse().ok()?;
    value.is_finite().then_some(value)
}

/// The `(value, unit phrase)` readings of the tokens before the connector:
/// a plain, attached, or exponent number (`12 inches`, `12in`, `8fl oz`,
/// `1e3 m`, `8 fluid ounces`) plus, for amounts grouped with a space
/// (`1 000 km`), the grouped reading. Readings whose phrase names no unit are
/// filtered by the caller.
fn left_quantities(tokens: &[&str]) -> Vec<(f64, String)> {
    let mut readings = Vec::new();
    let first = tokens[0];
    match first.find(|c: char| c.is_alphabetic() || c == '°') {
        Some(index) => {
            let (number, suffix) = first.split_at(index);
            if let Some(value) = parse_unit_number(number) {
                let mut phrase = suffix.to_string();
                for word in &tokens[1..] {
                    phrase.push(' ');
                    phrase.push_str(word);
                }
                readings.push((value, phrase));
            }
            // Scientific notation splits at the exponent letter, so when more
            // words follow, read the whole first token as the number too
            // (`1e3 m`, `1.5e3 m`, `-1e3 m`); `inf`/`NaN` stay rejected by
            // `parse_unit_number`'s finite check.
            if tokens.len() > 1 {
                if let Some(value) = parse_unit_number(first) {
                    readings.push((value, tokens[1..].join(" ")));
                }
            }
        }
        None => {
            if tokens.len() > 1 {
                if let Some(value) = parse_unit_number(first) {
                    readings.push((value, tokens[1..].join(" ")));
                }
            }
        }
    }
    // A space-grouped amount: a 1-3 digit first group, then 3-digit groups,
    // with an optional decimal part on the last group.
    for split in 2..tokens.len() {
        if tokens.len() - split > 3 {
            continue;
        }
        let mut digits = String::new();
        let mut fraction: Option<String> = None;
        let mut negative = false;
        let mut valid = true;
        for (index, group) in tokens[..split].iter().enumerate() {
            let body = if index == 0 {
                match group.strip_prefix('-') {
                    Some(rest) => {
                        negative = true;
                        rest
                    }
                    None => group,
                }
            } else {
                group
            };
            let last = index + 1 == split;
            let separator = if last && index > 0 {
                body.rfind([',', '.'])
            } else {
                None
            };
            if let Some(separator) = separator {
                let (integer, rest) = body.split_at(separator);
                let fraction_part = &rest[1..];
                if integer.len() != 3
                    || !integer.bytes().all(|byte| byte.is_ascii_digit())
                    || fraction_part.is_empty()
                    || !fraction_part.bytes().all(|byte| byte.is_ascii_digit())
                {
                    valid = false;
                    break;
                }
                digits.push_str(integer);
                fraction = Some(fraction_part.to_string());
                continue;
            }
            let expected = if index == 0 { None } else { Some(3) };
            if !body.bytes().all(|byte| byte.is_ascii_digit())
                || body.is_empty()
                || expected.is_some_and(|length| body.len() != length)
                || (index == 0 && body.len() > 3)
            {
                valid = false;
                break;
            }
            digits.push_str(body);
        }
        if !valid {
            continue;
        }
        let mut number = String::new();
        if negative {
            number.push('-');
        }
        number.push_str(&digits);
        if let Some(fraction) = &fraction {
            number.push('.');
            number.push_str(fraction);
        }
        if let Ok(value) = number.parse::<f64>() {
            if value.is_finite() {
                readings.push((value, tokens[split..].join(" ")));
            }
        }
    }
    readings
}

/// The abbreviation for a lowercase unit phrase, or `None` for unknown or
/// ambiguous phrases. Periods are ignored and hyphens read as spaces, so
/// `u.s. fluid ounces` and `fluid-ounce` name the same unit.
fn canonical_unit(phrase: &str) -> Option<&'static str> {
    let mut variants = vec![phrase.to_string()];
    let without_periods = phrase.replace('.', "");
    if without_periods != phrase {
        variants.push(without_periods);
    }
    let hyphen_spaced = phrase.replace('-', " ");
    if hyphen_spaced != phrase {
        variants.push(hyphen_spaced);
    }
    let units = UNIT_TABLE
        .iter()
        .map(|(name, _, _, aliases)| (*name, *aliases))
        .chain(TEMPERATURE_UNITS.iter().copied());
    let mut found: Option<&'static str> = None;
    for (name, aliases) in units {
        if variants
            .iter()
            .any(|variant| variant == name || aliases.contains(&variant.as_str()))
        {
            if found.is_some_and(|previous| previous != name) {
                return None;
            }
            found = Some(name);
        }
    }
    found
}

/// How a unit is written in a copyable answer. The fluid ounce is the US
/// fluid ounce, and the answer says so wherever it appears.
fn unit_display_name(unit: &str) -> String {
    if unit == "floz" {
        "floz (US fluid ounce)".to_string()
    } else {
        unit.to_string()
    }
}

fn convert_value(value: f64, from: &str, to: &str) -> Option<f64> {
    // Temperature conversion is affine.
    if let Some(result) = convert_temperature(value, from, to) {
        return Some(result);
    }
    let (from_factor, from_family) = unit_factor(from)?;
    let (to_factor, to_family) = unit_factor(to)?;
    if from_family != to_family {
        return None;
    }
    Some(value * from_factor / to_factor)
}

fn unit_factor(unit: &str) -> Option<(f64, &'static str)> {
    UNIT_TABLE
        .iter()
        .find(|(name, _, _, _)| *name == unit)
        .map(|(_, family, factor, _)| (*factor, *family))
}

fn convert_temperature(value: f64, from: &str, to: &str) -> Option<f64> {
    let celsius = match from {
        "c" => value,
        "f" => (value - 32.0) * 5.0 / 9.0,
        "k" => value - 273.15,
        _ => return None,
    };
    match to {
        "c" => Some(celsius),
        "f" => Some(celsius * 9.0 / 5.0 + 32.0),
        "k" => Some(celsius + 273.15),
        _ => None,
    }
}

/// Renders a local date/time query deterministically from the supplied clock.
pub fn render_date_query(query: &str, now: &LocalTime) -> Option<String> {
    let lowered = query.trim().to_lowercase();
    match lowered.as_str() {
        "date" | "today" => Some(now.iso_date()),
        "time" | "now" => Some(format!("{} ({})", now.iso_datetime(), now.utc_offset())),
        "tomorrow" => Some(civil_to_iso(add_days(now, 1))),
        "yesterday" => Some(civil_to_iso(add_days(now, -1))),
        other => other
            .strip_prefix("epoch ")
            .and_then(|value| value.trim().parse::<i64>().ok())
            .and_then(|epoch| epoch_to_iso(epoch, now.utc_offset_seconds)),
    }
}

fn add_days(now: &LocalTime, days: i64) -> (i32, u32, u32) {
    let day_number = days_from_civil(now.year, now.month, now.day) + days;
    civil_from_days(day_number)
}

fn epoch_to_iso(epoch: i64, utc_offset_seconds: i32) -> Option<String> {
    let local = epoch + i64::from(utc_offset_seconds);
    let day_number = local.div_euclid(86_400);
    let second_of_day = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(day_number);
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year,
        month,
        day,
        second_of_day / 3600,
        (second_of_day % 3600) / 60,
        second_of_day % 60
    ))
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day = i64::from(day);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = month + if month < 10 { 3 } else { -9 };
    (
        (year + i64::from(month <= 2)) as i32,
        month as u32,
        day as u32,
    )
}

fn civil_to_iso((year, month, day): (i32, u32, u32)) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// Parses a CSS-style hexadecimal, RGB, or HSL color.
pub fn parse_color(query: &str) -> Option<[u8; 3]> {
    let query = query.trim();
    if let Some(hex) = query.strip_prefix('#') {
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => Some([
                u8::from_str_radix(&hex[0..1].repeat(2), 16).ok()?,
                u8::from_str_radix(&hex[1..2].repeat(2), 16).ok()?,
                u8::from_str_radix(&hex[2..3].repeat(2), 16).ok()?,
            ]),
            6 => Some([
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
            ]),
            _ => None,
        };
    }
    let lowered = query.to_ascii_lowercase();
    if let Some(values) = lowered
        .strip_prefix("rgb(")
        .and_then(|value| value.strip_suffix(')'))
    {
        let parts: Vec<_> = values.split(',').map(str::trim).collect();
        if parts.len() != 3 {
            return None;
        }
        let mut rgb = [0; 3];
        for (index, part) in parts.iter().enumerate() {
            if let Some(percent) = part.strip_suffix('%') {
                let value: f64 = percent.parse().ok()?;
                if !(0.0..=100.0).contains(&value) {
                    return None;
                }
                rgb[index] = (value * 255.0 / 100.0 + 0.5).floor() as u8;
            } else {
                rgb[index] = part.parse().ok()?;
            }
        }
        return Some(rgb);
    }
    let values = lowered
        .strip_prefix("hsl(")
        .and_then(|value| value.strip_suffix(')'))?;
    let parts: Vec<_> = values.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return None;
    }
    let hue: f64 = parts[0].parse().ok()?;
    let saturation: f64 = parts[1].strip_suffix('%')?.parse().ok()?;
    let lightness: f64 = parts[2].strip_suffix('%')?.parse().ok()?;
    if !(0.0..=360.0).contains(&hue)
        || !(0.0..=100.0).contains(&saturation)
        || !(0.0..=100.0).contains(&lightness)
    {
        return None;
    }
    Some(hsl_to_rgb(hue, saturation / 100.0, lightness / 100.0))
}

fn hsl_to_rgb(hue: f64, saturation: f64, lightness: f64) -> [u8; 3] {
    if saturation == 0.0 {
        let value = (lightness * 255.0).round() as u8;
        return [value; 3];
    }
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let sector = (hue / 60.0) % 6.0;
    let secondary = chroma * (1.0 - ((sector % 2.0) - 1.0).abs());
    let (red, green, blue) = match sector {
        value if value < 1.0 => (chroma, secondary, 0.0),
        value if value < 2.0 => (secondary, chroma, 0.0),
        value if value < 3.0 => (0.0, chroma, secondary),
        value if value < 4.0 => (0.0, secondary, chroma),
        value if value < 5.0 => (secondary, 0.0, chroma),
        _ => (chroma, 0.0, secondary),
    };
    let match_value = lightness - chroma / 2.0;
    [
        ((red + match_value) * 255.0).round() as u8,
        ((green + match_value) * 255.0).round() as u8,
        ((blue + match_value) * 255.0).round() as u8,
    ]
}

fn rgb_to_hsl(rgb: [u8; 3]) -> (u16, u8, u8) {
    let red = f64::from(rgb[0]) / 255.0;
    let green = f64::from(rgb[1]) / 255.0;
    let blue = f64::from(rgb[2]) / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = (max + min) / 2.0;
    if (max - min).abs() < f64::EPSILON {
        return (0, 0, (lightness * 100.0).round() as u8);
    }
    let delta = max - min;
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let mut hue = if (max - red).abs() < f64::EPSILON {
        ((green - blue) / delta) % 6.0
    } else if (max - green).abs() < f64::EPSILON {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    };
    if hue < 0.0 {
        hue += 6.0;
    }
    (
        (hue * 60.0).round() as u16 % 360,
        (saturation * 100.0).round() as u8,
        (lightness * 100.0).round() as u8,
    )
}

pub fn color_notations(rgb: [u8; 3]) -> [(String, String); 3] {
    let (hue, saturation, lightness) = rgb_to_hsl(rgb);
    [
        (
            format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]),
            "Hex color".to_string(),
        ),
        (
            format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2]),
            "RGB color".to_string(),
        ),
        (
            format!("hsl({hue}, {saturation}%, {lightness}%)"),
            "HSL color".to_string(),
        ),
    ]
}

fn month_number(name: &str) -> Option<u32> {
    [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ]
    .iter()
    .position(|month| month.starts_with(name))
    .map(|month| month as u32 + 1)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    (days_from_civil(next.0, next.1, 1) - days_from_civil(year, month, 1)) as u32
}

fn parse_month_day(query: &str) -> Option<(u32, u32)> {
    let parts: Vec<_> = query.split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    if let (Ok(day), Some(month)) = (parts[0].parse::<u32>(), month_number(parts[1])) {
        if day > 0 {
            return Some((month, day));
        }
    }
    if let (Some(month), Ok(day)) = (month_number(parts[0]), parts[1].parse::<u32>()) {
        if day > 0 {
            return Some((month, day));
        }
    }
    None
}

pub fn render_month_day_query(query: &str, now: &LocalTime) -> Option<String> {
    let lowered = query.trim().to_ascii_lowercase();
    let (month, day) = parse_month_day(&lowered)?;
    for offset in 0..=8 {
        let year = now.year + offset;
        if day > days_in_month(year, month) {
            continue;
        }
        if offset == 0
            && days_from_civil(year, month, day) < days_from_civil(now.year, now.month, now.day)
        {
            continue;
        }
        return Some(civil_to_iso((year, month, day)));
    }
    None
}

pub fn render_days_until_query(query: &str, now: &LocalTime) -> Option<String> {
    let lowered = query.trim().to_ascii_lowercase();
    let date = lowered.strip_prefix("days until")?.trim();
    let rendered = render_month_day_query(date, now)?;
    let mut parts = rendered.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    let count = days_from_civil(year, month, day) - days_from_civil(now.year, now.month, now.day);
    Some(format!("{count} days until {rendered}"))
}

pub const EMOJI_TABLE: [(&str, &str); 64] = [
    ("grinning", "😀"),
    ("smile", "😄"),
    ("laugh", "😆"),
    ("wink", "😉"),
    ("blush", "😊"),
    ("heart eyes", "😍"),
    ("thinking", "🤔"),
    ("neutral", "😐"),
    ("worried", "😟"),
    ("cry", "😢"),
    ("angry", "😠"),
    ("sleep", "😴"),
    ("cool", "😎"),
    ("party", "🥳"),
    ("shrug", "🤷"),
    ("facepalm", "🤦"),
    ("thumbs up", "👍"),
    ("thumbs down", "👎"),
    ("ok hand", "👌"),
    ("clap", "👏"),
    ("wave", "👋"),
    ("pray", "🙏"),
    ("muscle", "💪"),
    ("eyes", "👀"),
    ("heart", "❤️"),
    ("broken heart", "💔"),
    ("fire", "🔥"),
    ("star", "⭐"),
    ("sparkles", "✨"),
    ("rocket", "🚀"),
    ("tada", "🎉"),
    ("check mark", "✅"),
    ("cross mark", "❌"),
    ("warning", "⚠️"),
    ("info", "ℹ️"),
    ("question", "❓"),
    ("exclamation", "❗"),
    ("bulb", "💡"),
    ("wrench", "🔧"),
    ("hammer", "🔨"),
    ("gear", "⚙️"),
    ("lock", "🔒"),
    ("unlock", "🔓"),
    ("key", "🔑"),
    ("shield", "🛡️"),
    ("link", "🔗"),
    ("paperclip", "📎"),
    ("memo", "📝"),
    ("book", "📖"),
    ("books", "📚"),
    ("folder", "📁"),
    ("file", "📄"),
    ("chart", "📊"),
    ("calendar", "📅"),
    ("clock", "🕒"),
    ("hourglass", "⌛"),
    ("magnifier", "🔍"),
    ("bell", "🔔"),
    ("megaphone", "📣"),
    ("mail", "✉️"),
    ("phone", "📞"),
    ("computer", "💻"),
    ("bug", "🐛"),
    ("coffee", "☕"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnabledProviders {
    pub applications: bool,
    pub files: bool,
    pub scripts: bool,
    pub emoji: bool,
    pub windows: bool,
    pub clipboard: bool,
    /// Snippet results require the snippet feature.
    pub snippets: bool,
}

impl Default for EnabledProviders {
    fn default() -> Self {
        Self {
            applications: true,
            files: false,
            scripts: true,
            emoji: true,
            windows: true,
            clipboard: true,
            snippets: true,
        }
    }
}

pub struct SearchInput<'a> {
    pub query: &'a str,
    pub max_results: usize,
    pub providers: EnabledProviders,
    pub applications: &'a [CommandItem],
    pub files: &'a [PathBuf],
    pub windows: &'a [CommandItem],
    pub clipboard: &'a [CommandItem],
    pub features: &'a [CommandItem],
    pub now: Option<&'a LocalTime>,
    pub ranking: &'a CommandRanking,
    pub configured_scripts: &'a [CommandScriptConfiguration],
}

#[derive(Debug, Clone, Default)]
pub struct CommandIndex {
    builtins: Vec<CommandItem>,
    snippets: Vec<CommandItem>,
    scripts: Vec<CommandItem>,
    emoji: Vec<CommandItem>,
}

impl CommandIndex {
    pub fn new(
        snippets: impl IntoIterator<Item = CommandItem>,
        scripts: &[CommandScriptConfiguration],
    ) -> Self {
        Self {
            builtins: kestrel_commands(),
            snippets: snippets.into_iter().collect(),
            scripts: scripts
                .iter()
                .enumerate()
                .map(|(index, script)| {
                    CommandItem::new(
                        format!("script:{}", script.name),
                        CommandSource::Script,
                        script.name.clone(),
                        format!(
                            "{} · timeout {} ms",
                            script.executable, script.timeout_millis
                        ),
                        CommandAction::RunScript { index },
                    )
                })
                .collect(),
            emoji: EMOJI_TABLE
                .iter()
                .map(|(name, symbol)| {
                    CommandItem::new(
                        format!("emoji:{name}"),
                        CommandSource::Emoji,
                        format!("{symbol} {name}"),
                        "Insert emoji".to_string(),
                        CommandAction::InsertText((*symbol).to_string()),
                    )
                    .with_keywords(["emoji", "symbol"])
                })
                .collect(),
        }
    }

    pub fn search(&self, input: SearchInput<'_>) -> Vec<CommandResult> {
        let query = input.query.trim();
        if query.chars().count() < kestrel_core::MIN_COMMAND_QUERY_CHARS {
            return Vec::new();
        }
        let max_results = input
            .max_results
            .clamp(1, kestrel_core::MAX_COMMAND_RESULTS as usize);
        let mut results: Vec<CommandResult> = Vec::new();

        let mut consider = |item: &CommandItem, bonus: i64| {
            if let Some((score, matched_on)) = item.score(query) {
                results.push(CommandResult {
                    item: item.clone(),
                    score: score + bonus,
                    pinned: input.ranking.is_pinned(&item.id),
                    usage: input.ranking.usage(&item.id),
                    matched_on,
                });
            }
        };

        for item in &self.builtins {
            consider(item, 20);
        }
        let lowered_query = query.to_lowercase();
        for item in input.features {
            // A switch leads only when the query names its feature; scattered
            // letters across a label are no reason to outrank other results.
            let names_feature = item.title.to_lowercase().contains(&lowered_query)
                || item
                    .keywords
                    .iter()
                    .any(|keyword| keyword.to_lowercase().contains(&lowered_query));
            if names_feature {
                // The page result leads its switch, which stays next.
                let bonus = if matches!(&item.action, CommandAction::OpenFeature { .. }) {
                    41
                } else {
                    40
                };
                consider(item, bonus);
            }
        }
        if input.providers.windows {
            for item in input.windows {
                consider(item, 5);
            }
        }
        if input.providers.clipboard {
            for item in input.clipboard {
                consider(item, 5);
            }
        }
        if input.providers.snippets {
            for item in &self.snippets {
                let exact_trigger = item
                    .trigger
                    .as_deref()
                    .is_some_and(|trigger| trigger.trim().eq_ignore_ascii_case(query));
                consider(
                    item,
                    15 + if exact_trigger {
                        EXACT_TRIGGER_BONUS
                    } else {
                        0
                    },
                );
            }
        }
        if input.providers.scripts {
            for item in &self.scripts {
                consider(item, 10);
            }
        }
        if input.providers.applications {
            for item in input.applications {
                consider(item, 5);
            }
        }
        if input.providers.emoji {
            for item in &self.emoji {
                consider(item, 0);
            }
        }
        if input.providers.files {
            for path in input.files {
                let title = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                let item = CommandItem::new(
                    format!("file:{}", path.display()),
                    CommandSource::File,
                    title,
                    path.display().to_string(),
                    CommandAction::OpenFile(path.clone()),
                );
                consider(&item, 0);
            }
        }
        if let Some(rgb) = parse_color(query) {
            for (notation, detail) in color_notations(rgb) {
                let id = if notation.starts_with('#') {
                    "color:hex"
                } else if notation.starts_with("rgb") {
                    "color:rgb"
                } else {
                    "color:hsl"
                };
                results.push(CommandResult {
                    item: CommandItem::new(
                        id,
                        CommandSource::Color,
                        notation.clone(),
                        detail,
                        CommandAction::InsertText(notation),
                    )
                    .with_swatch(rgb),
                    score: 70,
                    pinned: false,
                    usage: 0,
                    matched_on: "computed",
                });
            }
        }

        if let Some(value) = evaluate_math(query) {
            let display = format_number(value);
            results.push(CommandResult {
                item: CommandItem::new(
                    "math:evaluate",
                    CommandSource::Math,
                    format!("{query} = {display}"),
                    "Copy the result to the clipboard",
                    CommandAction::InsertText(display.clone()),
                ),
                score: 60,
                pinned: false,
                usage: 0,
                matched_on: "computed",
            });
        }
        if let Some(conversion) = convert_units(query) {
            let fluid_ounces = conversion.from_unit == "floz" || conversion.to_unit == "floz";
            let display = format!(
                "{} {} = {} {}",
                format_number(conversion.value),
                unit_display_name(&conversion.from_unit),
                format_number(conversion.converted),
                unit_display_name(&conversion.to_unit)
            );
            let subtitle = if fluid_ounces {
                "Copy the conversion to the clipboard (US fluid ounces)"
            } else {
                "Copy the conversion to the clipboard"
            };
            results.push(CommandResult {
                item: CommandItem::new(
                    "units:convert",
                    CommandSource::Units,
                    display.clone(),
                    subtitle,
                    CommandAction::InsertText(display),
                ),
                score: 55,
                pinned: false,
                usage: 0,
                matched_on: "computed",
            });
        }
        if let Some(now) = input.now {
            if let Some(rendered) = render_date_query(query, now) {
                results.push(CommandResult {
                    item: CommandItem::new(
                        "date:render",
                        CommandSource::Date,
                        rendered.clone(),
                        "Copy the value to the clipboard",
                        CommandAction::InsertText(rendered),
                    ),
                    score: 50,
                    pinned: false,
                    usage: 0,
                    matched_on: "computed",
                });
            }
            if let Some(rendered) = render_month_day_query(query, now) {
                results.push(CommandResult {
                    item: CommandItem::new(
                        "date:month-day",
                        CommandSource::Date,
                        rendered.clone(),
                        "Copy the next occurrence",
                        CommandAction::InsertText(rendered),
                    ),
                    score: 50,
                    pinned: false,
                    usage: 0,
                    matched_on: "computed",
                });
            }
            if let Some(rendered) = render_days_until_query(query, now) {
                results.push(CommandResult {
                    item: CommandItem::new(
                        "date:days-until",
                        CommandSource::Date,
                        rendered.clone(),
                        "Copy the number of days",
                        CommandAction::InsertText(rendered),
                    ),
                    score: 50,
                    pinned: false,
                    usage: 0,
                    matched_on: "computed",
                });
            }
            if let Some(rendered) = render_date_query(&format!("epoch {query}"), now) {
                results.push(CommandResult {
                    item: CommandItem::new(
                        "date:epoch",
                        CommandSource::Date,
                        rendered,
                        "Copy the local time to the clipboard",
                        CommandAction::InsertText(query.to_string()),
                    ),
                    score: 40,
                    pinned: false,
                    usage: 0,
                    matched_on: "computed",
                });
            }
        }
        if let Some(url) = normalize_url(query) {
            results.push(CommandResult {
                item: CommandItem::new(
                    "url:open",
                    CommandSource::Url,
                    format!("Open {url}"),
                    "Open the link with the desktop handler",
                    CommandAction::OpenUrl(url),
                ),
                score: 45,
                pinned: false,
                usage: 0,
                matched_on: "computed",
            });
        }

        results.sort_by(|left, right| {
            right
                .pinned
                .cmp(&left.pinned)
                .then_with(|| right.score.cmp(&left.score))
                .then_with(|| right.usage.cmp(&left.usage))
                .then_with(|| left.item.title.len().cmp(&right.item.title.len()))
                .then_with(|| left.item.id.cmp(&right.item.id))
        });
        results.truncate(max_results);
        results
    }
}

/// Formats a computed number with bounded precision and omits a trailing `.0`.
///
/// A non-zero magnitude below one millionth switches to exponent notation
/// (`1e-9`, `2.5e-7`) with up to seven significant digits. Between one
/// millionth and one tenth, the decimals grow so six significant digits
/// survive (`0.00000621371`). Everything else keeps the six-decimal form, whose
/// rounding hides arithmetic noise.
pub fn format_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    if value.abs() < 1e-6 {
        let rendered = format!("{value:.6e}");
        let (mantissa, exponent) = rendered
            .split_once('e')
            .expect("scientific formatting has an exponent");
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        return format!("{mantissa}e{exponent}");
    }
    let decimals = if value.abs() < 0.1 {
        // floor(log10) is between -6 and -2 here, so this is 7..=11 decimals.
        (5 - value.abs().log10().floor() as i32) as usize
    } else {
        6
    };
    let rendered = format!("{value:.decimals$}");
    let trimmed = rendered.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}

/// Accepts `https://…` directly and `example.com` as a likely link.
pub fn normalize_url(query: &str) -> Option<String> {
    let query = query.trim();
    if query.contains(' ') || query.chars().count() < 4 {
        return None;
    }
    if let Some(rest) = query
        .strip_prefix("https://")
        .or_else(|| query.strip_prefix("http://"))
    {
        if rest.len() >= 4 && rest.contains('.') {
            return Some(query.to_string());
        }
        return None;
    }
    // A bare host must look like a domain, which keeps ordinary words out.
    let (host, _) = query.split_once('/').unwrap_or((query, ""));
    let mut parts = host.split('.');
    let first = parts.next().unwrap_or_default();
    let last = parts.next_back().unwrap_or_default();
    if first.len() >= 2
        && last.len() >= 2
        && last
            .chars()
            .all(|character| character.is_ascii_alphabetic())
        && host
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-_/%?=&#:+".contains(character))
    {
        return Some(format!("https://{query}"));
    }
    None
}

fn kestrel_commands() -> Vec<CommandItem> {
    let mut commands = vec![
        CommandItem::new(
            "kestrel:open-window",
            CommandSource::Kestrel,
            "Open the Kestrel window",
            "Show the main panel",
            CommandAction::Kestrel("open_window".to_string()),
        )
        .with_keywords(["show", "window", "focus"]),
        CommandItem::new(
            "kestrel:refresh",
            CommandSource::Kestrel,
            "Refresh capabilities and panels",
            "Re-run probes and update clipboard and audio state",
            CommandAction::Kestrel("refresh".to_string()),
        )
        .with_keywords(["reload", "rescan", "probe"]),
        CommandItem::new(
            "kestrel:preset-essentials",
            CommandSource::Kestrel,
            "Apply the Essentials preset",
            "Core monitoring, audio, power, and session controls",
            CommandAction::Kestrel("preset_essentials".to_string()),
        )
        .with_keywords(["preset", "minimal"]),
        CommandItem::new(
            "kestrel:preset-balanced",
            CommandSource::Kestrel,
            "Apply the Balanced preset",
            "Every supported feature except clipboard history and global shortcuts",
            CommandAction::Kestrel("preset_balanced".to_string()),
        )
        .with_keywords(["preset", "default"]),
        CommandItem::new(
            "kestrel:preset-everything",
            CommandSource::Kestrel,
            "Apply the Everything preset",
            "Every configurable feature",
            CommandAction::Kestrel("preset_everything".to_string()),
        )
        .with_keywords(["preset", "all"]),
        CommandItem::new(
            "kestrel:undo-preset",
            CommandSource::Kestrel,
            "Undo the last preset",
            "Restore the previous feature enablement",
            CommandAction::Kestrel("undo_preset".to_string()),
        )
        .with_keywords(["revert", "preset"]),
        CommandItem::new(
            "kestrel:wipe-clipboard",
            CommandSource::Kestrel,
            "Wipe clipboard history",
            "Clear the live selection and every retained entry",
            CommandAction::Kestrel("wipe_clipboard".to_string()),
        )
        .with_keywords(["clipboard", "clear", "privacy"])
        .with_destructive(
            "Wipe clipboard history",
            "Clears the live selection and every retained clipboard entry, including saved pins. This cannot be undone.",
        ),
        CommandItem::new(
            "kestrel:clear-selection",
            CommandSource::Kestrel,
            "Clear the live clipboard selection",
            "Retained entries stay",
            CommandAction::Kestrel("clear_selection".to_string()),
        )
        .with_keywords(["clipboard", "selection"]),
        CommandItem::new(
            "kestrel:clean-link",
            CommandSource::Kestrel,
            "Clean link on clipboard",
            "Remove tracking parameters from a single copied http or https link",
            CommandAction::Kestrel("clean_link".to_string()),
        )
        .with_keywords(["url", "link", "tracking", "utm", "clean", "clipboard"]),
        CommandItem::new(
            "kestrel:reset-command-ranking",
            CommandSource::Kestrel,
            "Reset command ranking",
            "Drop pins and learned counts",
            CommandAction::Kestrel("reset_ranking".to_string()),
        )
        .with_keywords(["forget", "learning", "usage", "privacy"])
        .with_destructive(
            "Reset command ranking",
            "Deletes every pinned command and learned usage count. This cannot be undone.",
        ),
        CommandItem::new(
            "kestrel:microphone_toggle",
            CommandSource::Kestrel,
            "Toggle microphone mute",
            "Mute or unmute every input from the backend state",
            CommandAction::Kestrel("microphone_toggle".to_string()),
        )
        .with_keywords(["mic", "mute", "microphone"]),
        CommandItem::new(
            "kestrel:speed_test",
            CommandSource::Kestrel,
            "Run network speed test",
            "Contacts speed.cloudflare.com and transfers a bounded amount of data",
            CommandAction::Kestrel("speed_test".to_string()),
        )
        .with_keywords(["speed", "bandwidth", "internet"]),
    ];

    for toggle in kestrel_platform::quick_toggles::ALL_QUICK_TOGGLES {
        let item = CommandItem::new(
            format!("kestrel:toggle:{}", toggle.feature_id()),
            CommandSource::Kestrel,
            format!("Toggle {}", toggle.label()),
            toggle.requirement().to_string(),
            CommandAction::Kestrel(format!("toggle:{}", toggle.feature_id())),
        )
        .with_keywords(["toggle", "switch"]);
        let item = if toggle == kestrel_platform::quick_toggles::QuickToggleId::EmptyTrash {
            item.with_destructive(
                "Empty Trash",
                "Permanently removes every item in the current user's local Trash. Remote Trash is excluded.",
            )
        } else {
            item
        };
        commands.push(item);
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;
    use kestrel_core::MAX_COMMAND_RESULTS;

    const NOW: LocalTime = LocalTime {
        year: 2026,
        month: 10,
        day: 2,
        hour: 9,
        minute: 5,
        second: 7,
        utc_offset_seconds: 7200,
    };

    fn application(index: usize, title: &str) -> CommandItem {
        CommandItem::new(
            format!("application:{index}"),
            CommandSource::Application,
            title.to_string(),
            "Launch".to_string(),
            CommandAction::OpenApplication { index },
        )
    }

    fn index() -> CommandIndex {
        CommandIndex::new(
            vec![
                CommandItem::new(
                    "snippet:Address",
                    CommandSource::Snippet,
                    "Address",
                    "Contact",
                    CommandAction::InsertText("Street 1".to_string()),
                )
                .with_keywords(["snippet"])
                .with_trigger(Some(";addr".to_owned())),
            ],
            &[],
        )
    }

    fn empty_ranking() -> CommandRanking {
        CommandRanking::default()
    }

    #[test]
    fn fuzzy_matching_prefers_prefixes_and_consecutive_runs() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert!(fuzzy_score("ab", "zzz").is_none());

        let prefix = fuzzy_score("ref", "Refresh capabilities").expect("prefix matches");
        let middle = fuzzy_score("ref", "Firefox refresh menu").expect("a later match matches");
        assert!(prefix > middle, "{prefix} should beat {middle}");

        let consecutive = fuzzy_score("cap", "capability").expect("match");
        let scattered = fuzzy_score("cap", "c-a-p").expect("match");
        assert!(
            consecutive > scattered,
            "a contiguous match outranks a scattered one: {consecutive} vs {scattered}"
        );

        let prefix = fuzzy_score("cap", "capability").expect("match");
        let later = fuzzy_score("cap", "recaplike").expect("match");
        assert!(prefix > later, "a prefix match outranks a later one");

        assert!(
            fuzzy_score("REF", "refresh").is_some(),
            "matching is case-insensitive"
        );
    }

    #[test]
    fn ranking_stores_identifiers_and_counts_only_and_resets() {
        let mut ranking = CommandRanking::default();
        assert_eq!(ranking.record_use("kestrel:refresh"), 1);
        assert_eq!(ranking.record_use("kestrel:refresh"), 2);
        assert_eq!(ranking.usage("kestrel:refresh"), 2);
        assert_eq!(ranking.usage("unknown"), 0);

        ranking.set_pinned("kestrel:refresh", true);
        assert!(ranking.is_pinned("kestrel:refresh"));
        assert_eq!(ranking.entries(), vec![("kestrel:refresh".to_string(), 2)]);
        assert_eq!(
            ranking.pinned_entries(),
            vec!["kestrel:refresh".to_string()]
        );

        let typed = "quarterly revenue numbers";
        let debug = format!("{ranking:?}");
        assert!(
            debug.contains("kestrel:refresh"),
            "identifiers are retained"
        );
        for word in typed.split_whitespace() {
            assert!(
                !debug.contains(word),
                "query text must never reach the learned state: {debug}"
            );
        }
        let computed_query = "#d02020";
        ranking.record_use("color:hex");
        assert!(!format!("{ranking:?}").contains(computed_query));

        ranking.reset();
        assert_eq!(ranking.usage("kestrel:refresh"), 0);
        assert!(!ranking.is_pinned("kestrel:refresh"));
    }

    #[test]
    fn ranking_evicts_the_least_used_identifier_at_the_bound() {
        let mut ranking = CommandRanking::default();
        for index in 0..MAX_COMMAND_USAGE_ENTRIES {
            ranking.record_use(&format!("id{index:04}"));
        }
        ranking.record_use("id0001");
        assert_eq!(
            ranking.usage("id0001"),
            2,
            "existing entries keep counting at the bound"
        );

        ranking.record_use("brand-new");
        assert_eq!(ranking.entries().len(), MAX_COMMAND_USAGE_ENTRIES);
        assert_eq!(
            ranking.usage("id0000"),
            0,
            "the least used identifier is evicted"
        );
        assert_eq!(ranking.usage("brand-new"), 1);
    }

    #[test]
    fn math_evaluates_localized_expressions_and_rejects_invalid_input() {
        let cases = [
            ("2+3*4", Some(14.0)),
            ("(2+3)*4", Some(20.0)),
            ("2^10", Some(1024.0)),
            ("10/4", Some(2.5)),
            ("7 % 3", Some(1.0)),
            ("-4 + 1", Some(-3.0)),
            ("1 000 + 24", Some(1024.0)),
            ("1 234 567", Some(1_234_567.0)),
            ("1'234.5", Some(1_234.5)),
            ("1 234,5", Some(1_234.5)),
            ("3,5 * 2", Some(7.0)),
            ("1 234,567", Some(1234.567)),
            ("1'234,567", Some(1234.567)),
            ("1,234", Some(1.234)),
            ("1234,567", Some(1234.567)),
            ("1/0", None),
            ("2+", None),
            ("(2+3", None),
            ("rm -rf /", None),
            ("date", None),
            ("1+2abc", None),
            ("1,234,567", None),
            ("12 34", None),
            ("1 2345", None),
            ("1'23", None),
        ];
        for (input, expected) in cases {
            assert_eq!(evaluate_math(input), expected, "{input}");
        }
    }

    #[test]
    fn units_convert_within_a_family_and_reject_cross_family_queries() {
        let conversion = convert_units("10 km to mi").expect("length converts");
        assert!((conversion.converted - 6.21371192).abs() < 1e-6);
        assert_eq!(conversion.from_unit, "km");
        assert_eq!(conversion.to_unit, "mi");

        let temperature = convert_units("100 c to f").expect("temperature converts");
        assert!((temperature.converted - 212.0).abs() < 1e-9);

        let data = convert_units("1 mib to kib").expect("binary data converts");
        assert!((data.converted - 1024.0).abs() < 1e-9);

        for (query, from, expected, to) in [
            ("12 inch in cm", "in", 30.48, "cm"),
            ("12 inches to centimetres", "in", 30.48, "cm"),
            ("12 in in cm", "in", 30.48, "cm"),
            ("12 in to cm", "in", 30.48, "cm"),
            ("12in to cm", "in", 30.48, "cm"),
            ("5kg in lb", "kg", 11.023113109243878, "lb"),
            ("3 feet as m", "ft", 0.9144, "m"),
            ("2 Kilograms to pounds", "kg", 4.409245243697551, "lb"),
            ("2 litres in liters", "l", 2.0, "l"),
            ("1,000 miles to km", "mi", 1609.344, "km"),
            ("90 minutes in hours", "min", 1.5, "h"),
            ("3 days to hrs", "day", 72.0, "h"),
            ("-40°C in fahrenheit", "c", -40.0, "f"),
            ("1 kilometre to metres", "km", 1000.0, "m"),
            ("1 kilometers to meters", "km", 1000.0, "m"),
            ("100 centimetres to metres", "cm", 1.0, "m"),
            ("100 centimeters to meters", "cm", 1.0, "m"),
            ("1,000 millimetres to metres", "mm", 1.0, "m"),
            ("1000 millimeters to meters", "mm", 1.0, "m"),
            ("1,000 millilitres to litres", "ml", 1.0, "l"),
            ("1000 milliliters to liters", "ml", 1.0, "l"),
            ("2 litres in liters", "l", 2.0, "l"),
            ("8 floz to ml", "floz", 236.5882365, "ml"),
            ("8 fl oz to ml", "floz", 236.5882365, "ml"),
            ("8 fluid ounces to ml", "floz", 236.5882365, "ml"),
            ("8 fluid ounce to millilitres", "floz", 236.5882365, "ml"),
            ("8fl oz to ml", "floz", 236.5882365, "ml"),
            ("8 floz to fluid ounces", "floz", 8.0, "floz"),
            ("8 ml to fl oz", "ml", 0.270512181614744, "floz"),
            ("1 kilomètre to metres", "km", 1000.0, "m"),
            ("2 kilomètres to metres", "km", 2000.0, "m"),
            ("100 centimètres to mètres", "cm", 1.0, "m"),
            ("1 kilome\u{302}tre to m", "km", 1000.0, "m"),
            // A precomposed and a decomposed spelling fold alike, and so does
            // an uppercase one.
            ("5 kiloḿetres in miles", "km", 3.1068559611866697, "mi"),
            (
                "5 kilom\u{0301}etres in miles",
                "km",
                3.1068559611866697,
                "mi",
            ),
            ("5 kilomètres in miles", "km", 3.1068559611866697, "mi"),
            (
                "5 kilome\u{0300}tres in miles",
                "km",
                3.1068559611866697,
                "mi",
            ),
            ("5 KILOMÈTRES in miles", "km", 3.1068559611866697, "mi"),
            ("1e3 m to km", "m", 1.0, "km"),
            ("1.5e3 m to km", "m", 1.5, "km"),
            ("1e-3 m to mm", "m", 1.0, "mm"),
            ("-1e3 m to km", "m", -1.0, "km"),
            ("1 000 km to m", "km", 1_000_000.0, "m"),
        ] {
            let conversion = convert_units(query).unwrap_or_else(|| panic!("{query} converts"));
            assert_eq!(
                (conversion.from_unit.as_str(), conversion.to_unit.as_str()),
                (from, to),
                "{query}"
            );
            assert!((conversion.converted - expected).abs() < 1e-9, "{query}");
        }

        assert_eq!(convert_units("10 km to kg"), None, "families never mix");
        assert_eq!(convert_units("10 km"), None);
        assert_eq!(convert_units("hello to world"), None);
        assert_eq!(convert_units("12 in cm"), None, "the connector is required");
        assert_eq!(convert_units("12 inch for cm"), None);
        assert_eq!(convert_units("12 big inches to cm"), None);
        assert_eq!(convert_units("in to cm"), None, "a number is required");
        assert_eq!(
            convert_units("10 kilometres to litres"),
            None,
            "families never mix, spelled out"
        );
        assert_eq!(convert_units("8 fl oz to km"), None, "families never mix");
        assert_eq!(convert_units("8 fluid ounces to grams"), None);
        assert_eq!(convert_units("10 parsecs to km"), None, "unknown unit");
        assert_eq!(convert_units("10 km to parsecs"), None, "unknown unit");
        assert_eq!(
            convert_units("8 fluid to ml"),
            None,
            "an incomplete two-word unit is not a unit"
        );
        assert_eq!(convert_units("8 fl to ml"), None, "bare fl is not a unit");
        assert_eq!(
            convert_units("inf m to km"),
            None,
            "an infinite amount is not a number"
        );
        assert_eq!(
            convert_units("8 oz to ml"),
            None,
            "mass ounces are not volume"
        );
    }

    #[test]
    fn date_queries_render_deterministically_from_the_supplied_clock() {
        let cases = [
            ("date", Some("2026-10-02")),
            ("today", Some("2026-10-02")),
            ("tomorrow", Some("2026-10-03")),
            ("yesterday", Some("2026-10-01")),
            ("time", Some("2026-10-02 09:05:07 (+02:00)")),
            ("epoch 1700000000", Some("2023-11-15 00:13:20")),
            ("nonsense", None),
            ("epoch not-a-number", None),
        ];
        for (query, expected) in cases {
            assert_eq!(
                render_date_query(query, &NOW).as_deref(),
                expected,
                "{query}"
            );
        }
    }

    #[test]
    fn month_and_year_boundaries_are_handled() {
        let december = LocalTime {
            year: 2026,
            month: 12,
            day: 31,
            ..NOW
        };
        assert_eq!(
            render_date_query("tomorrow", &december).as_deref(),
            Some("2027-01-01")
        );
        let january = LocalTime {
            year: 2027,
            month: 1,
            day: 1,
            ..NOW
        };
        assert_eq!(
            render_date_query("yesterday", &january).as_deref(),
            Some("2026-12-31")
        );
        let february = LocalTime {
            year: 2028,
            month: 2,
            day: 28,
            ..NOW
        };
        assert_eq!(
            render_date_query("tomorrow", &february).as_deref(),
            Some("2028-02-29")
        );
    }

    #[test]
    fn colors_support_hex_rgb_hsl_and_reject_invalid_values() {
        assert_eq!(parse_color("#abc"), Some([170, 187, 204]));
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("#é1"), None);
        assert_eq!(parse_color("#ééé"), None);
        assert_eq!(parse_color("rgb(32, 64, 128)"), Some([32, 64, 128]));
        assert_eq!(parse_color("rgb(100%, 0%, 50%)"), Some([255, 0, 128]));
        assert_eq!(parse_color("rgb(300, 0, 0)"), None);
        assert_eq!(parse_color("hsl(120, 50%, 50%)"), Some([64, 191, 64]));
        assert_eq!(parse_color("hsl(400, 50%, 50%)"), None);
        let rgb = parse_color("hsl(210, 40%, 60%)").expect("valid HSL");
        let hsl = color_notations(rgb)[2].0.clone();
        assert_eq!(parse_color(&hsl), Some(rgb));
    }

    #[test]
    fn month_day_queries_find_next_valid_occurrence() {
        let february = LocalTime {
            year: 2027,
            month: 3,
            day: 1,
            ..NOW
        };
        assert_eq!(
            render_month_day_query("feb 29", &february).as_deref(),
            Some("2028-02-29")
        );
        assert_eq!(render_month_day_query("apr 31", &NOW), None);
        assert_eq!(render_month_day_query("feb 0", &NOW), None);
        assert_eq!(
            render_month_day_query("25 december", &NOW).as_deref(),
            Some("2026-12-25")
        );
        let december = LocalTime {
            year: 2026,
            month: 12,
            day: 31,
            ..NOW
        };
        assert_eq!(
            render_days_until_query("days until jan 1", &december).as_deref(),
            Some("1 days until 2027-01-01")
        );
    }

    #[test]
    fn urls_are_accepted_only_when_they_look_like_links() {
        assert_eq!(
            normalize_url("https://example.com/path").as_deref(),
            Some("https://example.com/path")
        );
        assert_eq!(
            normalize_url("example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            normalize_url("docs.rs/serde"),
            Some("https://docs.rs/serde".to_string())
        );
        assert_eq!(normalize_url("hello"), None);
        assert_eq!(normalize_url("two words"), None);
        assert_eq!(
            normalize_url("a.b"),
            None,
            "single-letter labels are not links"
        );
    }

    #[test]
    fn search_returns_portable_results_without_any_integration() {
        let index = index();
        let ranking = empty_ranking();
        let results = index.search(SearchInput {
            query: "refresh",
            max_results: 10,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &ranking,
            configured_scripts: &[],
        });

        assert!(!results.is_empty());
        assert_eq!(results[0].item.id, "kestrel:refresh");
        assert_eq!(results[0].item.source, CommandSource::Kestrel);
        assert_eq!(results[0].matched_on, "title");
    }

    #[test]
    fn search_honours_computed_providers_and_pins() {
        let index = index();
        let mut ranking = empty_ranking();
        ranking.set_pinned("snippet:Address", true);
        let results = index.search(SearchInput {
            query: "address",
            max_results: 10,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &ranking,
            configured_scripts: &[],
        });
        assert_eq!(results[0].item.id, "snippet:Address");
        assert!(results[0].pinned);

        let math = index.search(SearchInput {
            query: "2+2",
            max_results: 10,
            providers: EnabledProviders::default(),
            applications: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            files: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        assert_eq!(math[0].item.source, CommandSource::Math);
        assert_eq!(math[0].item.title, "2+2 = 4");

        let units = index.search(SearchInput {
            query: "10 km to mi",
            max_results: 10,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        assert_eq!(units[0].item.source, CommandSource::Units);

        let fluid = index.search(SearchInput {
            query: "8 fluid ounces to ml",
            max_results: 10,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        let fluid = fluid
            .iter()
            .find(|result| result.item.id == "units:convert")
            .expect("fluid ounces convert");
        assert!(
            fluid.item.title.contains("US"),
            "the answer names the US fluid ounce: {}",
            fluid.item.title
        );
        match &fluid.item.action {
            CommandAction::InsertText(copied) => assert!(
                copied.contains("US"),
                "the copy names the US fluid ounce: {copied}"
            ),
            other => panic!("conversions copy their answer, got {other:?}"),
        }

        let date = index.search(SearchInput {
            query: "tomorrow",
            max_results: 10,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        assert_eq!(date[0].item.source, CommandSource::Date);
        assert_eq!(date[0].item.title, "2026-10-03");
    }

    #[test]
    fn snippets_are_offered_by_name_or_trigger_only_while_their_provider_is_on() {
        let index = index();
        let ranking = empty_ranking();
        let search = |query: &str, snippets: bool| {
            index.search(SearchInput {
                query,
                max_results: 10,
                providers: EnabledProviders {
                    snippets,
                    ..EnabledProviders::default()
                },
                applications: &[],
                files: &[],
                windows: &[],
                clipboard: &[],
                features: &[],
                now: Some(&NOW),
                ranking: &ranking,
                configured_scripts: &[],
            })
        };

        assert!(
            search("address", true)
                .iter()
                .any(|result| result.item.source == CommandSource::Snippet)
        );
        let exact = search(" ;ADDR ", true);
        assert_eq!(
            exact.first().map(|result| result.item.id.as_str()),
            Some("snippet:Address"),
            "an exact trigger ranks its snippet first"
        );
        assert_eq!(exact[0].matched_on, "trigger");
        assert!(
            search(";ad", true)
                .iter()
                .any(|result| result.item.source == CommandSource::Snippet),
            "a prefix of a trigger finds it"
        );
        for query in ["address", ";addr", ";ad"] {
            assert!(
                search(query, false)
                    .iter()
                    .all(|result| result.item.source != CommandSource::Snippet),
                "a stopped snippet feature contributes no runnable results"
            );
        }

        let unordered = CommandIndex::new(
            vec![
                CommandItem::new(
                    "snippet:Aardvark",
                    CommandSource::Snippet,
                    "Aardvark",
                    "Snippet",
                    CommandAction::InsertText("earlier alphabetically".to_string()),
                )
                .with_trigger(Some(";addr2".to_owned())),
                CommandItem::new(
                    "snippet:Zulu",
                    CommandSource::Snippet,
                    "Zulu",
                    "Snippet",
                    CommandAction::InsertText("exact trigger".to_string()),
                )
                .with_trigger(Some(";addr".to_owned())),
            ],
            &[],
        );
        let matched = unordered.search(SearchInput {
            query: " ;ADDR ",
            max_results: 10,
            providers: EnabledProviders {
                snippets: true,
                ..EnabledProviders::default()
            },
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &ranking,
            configured_scripts: &[],
        });
        assert_eq!(
            matched.first().map(|result| result.item.id.as_str()),
            Some("snippet:Zulu"),
            "an exact trigger keeps leading smaller alphabetical names"
        );
        assert_eq!(
            matched
                .iter()
                .filter(|result| result.item.source == CommandSource::Snippet)
                .count(),
            2,
            "both the exact trigger and the prefix match are offered"
        );
    }

    #[test]
    fn files_are_searched_only_when_their_provider_is_enabled() {
        let index = index();
        let files = vec![PathBuf::from("/home/user/report-final.pdf")];
        let disabled = index.search(SearchInput {
            query: "report",
            max_results: 10,
            providers: EnabledProviders {
                files: false,
                ..EnabledProviders::default()
            },
            applications: &[],
            files: &files,
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        assert!(
            disabled
                .iter()
                .all(|result| result.item.source != CommandSource::File),
            "file results need the file provider"
        );

        let enabled = index.search(SearchInput {
            query: "report",
            max_results: 10,
            providers: EnabledProviders {
                files: true,
                ..EnabledProviders::default()
            },
            applications: &[],
            files: &files,
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        assert_eq!(enabled[0].item.source, CommandSource::File);
        assert_eq!(enabled[0].item.title, "report-final.pdf");
    }

    #[test]
    fn search_is_bounded_truncated_and_short_queries_return_nothing() {
        let index = index();
        let ranking = empty_ranking();
        let results = index.search(SearchInput {
            query: "e",
            max_results: 3,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &ranking,
            configured_scripts: &[],
        });
        assert!(results.len() <= 3, "results honour the requested bound");

        let too_many = index.search(SearchInput {
            query: "e",
            max_results: MAX_COMMAND_RESULTS as usize * 4,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &ranking,
            configured_scripts: &[],
        });
        assert!(too_many.len() <= MAX_COMMAND_RESULTS as usize);

        assert!(
            index
                .search(SearchInput {
                    query: "",
                    max_results: 5,
                    providers: EnabledProviders::default(),
                    applications: &[],
                    files: &[],
                    windows: &[],
                    clipboard: &[],
                    features: &[],
                    now: Some(&NOW),
                    ranking: &ranking,
                    configured_scripts: &[],
                })
                .is_empty(),
            "an empty query has no results"
        );
    }

    #[test]
    fn applications_and_scripts_participate_with_their_own_actions() {
        let scripts = vec![CommandScriptConfiguration {
            name: "Restart audio".to_string(),
            executable: "/usr/bin/systemctl".to_string(),
            args: vec![
                "--user".to_string(),
                "restart".to_string(),
                "pipewire".to_string(),
            ],
            timeout_millis: 5_000,
            output_bytes: 4_096,
        }];
        let index = CommandIndex::new(Vec::new(), &scripts);
        let applications = vec![application(3, "Firefox")];

        let script_results = index.search(SearchInput {
            query: "restart",
            max_results: 5,
            providers: EnabledProviders::default(),
            applications: &applications,
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &scripts,
        });
        assert_eq!(script_results[0].item.source, CommandSource::Script);
        assert_eq!(
            script_results[0].item.action,
            CommandAction::RunScript { index: 0 }
        );

        let app_results = index.search(SearchInput {
            query: "firefox",
            max_results: 5,
            providers: EnabledProviders::default(),
            applications: &applications,
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: Some(&NOW),
            ranking: &empty_ranking(),
            configured_scripts: &scripts,
        });
        assert_eq!(app_results[0].item.source, CommandSource::Application);
        assert_eq!(
            app_results[0].item.action,
            CommandAction::OpenApplication { index: 3 }
        );
    }

    #[test]
    fn emoji_are_searchable_and_offered_as_insertions() {
        let index = CommandIndex::new(Vec::new(), &[]);
        let results = index.search(SearchInput {
            query: "rocket",
            max_results: 5,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: None,
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        assert_eq!(results[0].item.source, CommandSource::Emoji);
        assert!(matches!(
            &results[0].item.action,
            CommandAction::InsertText(text) if text == "🚀"
        ));

        let disabled = index.search(SearchInput {
            query: "rocket",
            max_results: 5,
            providers: EnabledProviders {
                emoji: false,
                ..EnabledProviders::default()
            },
            applications: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            files: &[],
            now: None,
            ranking: &empty_ranking(),
            configured_scripts: &[],
        });
        assert!(
            disabled
                .iter()
                .all(|result| result.item.source != CommandSource::Emoji)
        );
    }

    #[test]
    fn sources_declare_portability() {
        assert!(CommandSource::Kestrel.portable());
        assert!(CommandSource::Math.portable());
        assert!(!CommandSource::Application.portable());
        assert!(!CommandSource::File.portable());
    }

    #[test]
    fn feature_toggles_lead_only_when_the_query_names_the_feature() {
        let index = CommandIndex::new(Vec::new(), &[]);
        let feature = |id: &str, title: &str, keywords: [&'static str; 2]| {
            CommandItem::new(
                format!("feature:{id}"),
                CommandSource::Feature,
                title,
                format!("Feature {id}"),
                CommandAction::SetFeatureEnabled {
                    feature_id: id.to_owned(),
                    enabled: false,
                },
            )
            .with_keywords(keywords)
        };
        let open_feature = |id: &str, title: &str, keywords: [&'static str; 2]| {
            CommandItem::new(
                format!("feature-open:{id}"),
                CommandSource::Feature,
                title,
                "Go to the page that hosts it",
                CommandAction::OpenFeature {
                    feature_id: id.to_owned(),
                },
            )
            .with_keywords(keywords)
        };
        let features = [
            open_feature(
                "clipboard.history",
                "Open Clipboard history",
                ["clipboard", "history"],
            ),
            feature(
                "clipboard.history",
                "Turn off Clipboard history",
                ["clipboard", "history"],
            ),
            open_feature("session.lock", "Open Lock screen", ["lock", "screen"]),
            feature("session.lock", "Turn off Lock screen", ["lock", "screen"]),
        ];
        let search = |query| {
            index.search(SearchInput {
                query,
                max_results: 5,
                providers: EnabledProviders::default(),
                applications: &[],
                files: &[],
                windows: &[],
                clipboard: &[],
                features: &features,
                now: None,
                ranking: &empty_ranking(),
                configured_scripts: &[],
            })
        };
        let results = search("clipboard");
        assert_eq!(results[0].item.id, "feature-open:clipboard.history");
        assert_eq!(results[1].item.id, "feature:clipboard.history");
        assert!(
            search("token")
                .iter()
                .all(|result| result.item.source != CommandSource::Feature),
            "t-o-k-e-n is scattered through \"Turn off Lock screen\" but names no feature"
        );
    }

    #[test]
    fn numbers_format_without_noise() {
        // Ordinary results keep their short form: no trailing zeros and a
        // whole number without a decimal part.
        assert_eq!(format_number(4.0), "4");
        assert_eq!(format_number(2.5), "2.5");
        assert_eq!(format_number(1.0 / 3.0), "0.333333");
        assert_eq!(format_number(236.5882365), "236.588236");
        assert_eq!(format_number(30.48), "30.48");
        assert_eq!(format_number(212.0), "212");
        assert_eq!(format_number(-40.0), "-40");
        // Rounding noise below the displayed precision stays hidden.
        assert_eq!(format_number(0.1 + 0.2), "0.3");
        // Zero never keeps a sign.
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(-0.0), "0");
        // Below one millionth the answer stays non-zero with its leading
        // digits; one millionth itself still uses the ordinary form.
        assert_eq!(format_number(1e-6), "0.000001");
        // Between one millionth and one tenth, six significant digits survive.
        assert_eq!(format_number(6.213711922373339e-6), "0.00000621371");
        assert_eq!(format_number(-1.5e-6), "-0.0000015");
        assert_eq!(format_number(0.0123456789), "0.0123457");
        assert_eq!(format_number(0.07 + 1e-17), "0.07");
        assert_eq!(format_number(2.5e-7), "2.5e-7");
        assert_eq!(format_number(-2.5e-7), "-2.5e-7");
        assert_eq!(format_number(1e-9), "1e-9");
        assert_eq!(format_number(9.313225746154785e-10), "9.313226e-10");
        // Very large values keep the form they had before.
        assert_eq!(format_number(1e20), "100000000000000000000");
    }

    #[test]
    fn tiny_unit_conversions_display_and_copy_a_non_zero_answer() {
        let index = CommandIndex::new(Vec::new(), &[]);
        let search = |query| {
            index.search(SearchInput {
                query,
                max_results: 10,
                providers: EnabledProviders::default(),
                applications: &[],
                files: &[],
                windows: &[],
                clipboard: &[],
                features: &[],
                now: Some(&NOW),
                ranking: &empty_ranking(),
                configured_scripts: &[],
            })
        };

        // One millionth is the smallest ordinary answer.
        let conversion = convert_units("1 mm to km").expect("millimetres convert to kilometres");
        assert_eq!(conversion.converted, 1e-6);
        let result = search("1 mm to km")
            .into_iter()
            .find(|result| result.item.id == "units:convert")
            .expect("millimetres convert");
        assert_eq!(result.item.title, "1 mm = 0.000001 km");

        // A result below one millionth must not collapse into zero.
        let conversion = convert_units("1 mm to mi").expect("millimetres convert to miles");
        assert!(conversion.converted > 0.0 && conversion.converted < 1e-6);
        let result = search("1 mm to mi")
            .into_iter()
            .find(|result| result.item.id == "units:convert")
            .expect("millimetres convert to miles");
        assert_eq!(result.item.title, "1 mm = 6.213712e-7 mi");
        match &result.item.action {
            CommandAction::InsertText(copied) => assert_eq!(copied, &result.item.title),
            other => panic!("conversions copy their answer, got {other:?}"),
        }
    }

    #[test]
    fn builtin_catalog_covers_kestrel_actions_and_toggles() {
        let index = CommandIndex::new(Vec::new(), &[]);

        let ranking = empty_ranking();
        let results = index.search(SearchInput {
            query: "wipe clipboard",
            max_results: 5,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: None,
            ranking: &ranking,
            configured_scripts: &[],
        });
        assert_eq!(results[0].item.id, "kestrel:wipe-clipboard");
        assert_eq!(
            results[0].item.action,
            CommandAction::Kestrel("wipe_clipboard".to_string())
        );

        let results = index.search(SearchInput {
            query: "clean link",
            max_results: 5,
            providers: EnabledProviders::default(),
            applications: &[],
            files: &[],
            windows: &[],
            clipboard: &[],
            features: &[],
            now: None,
            ranking: &ranking,
            configured_scripts: &[],
        });
        assert_eq!(results[0].item.id, "kestrel:clean-link");
        assert_eq!(
            results[0].item.action,
            CommandAction::Kestrel("clean_link".to_string())
        );
    }

    fn press<'a>(
        key: ConfirmKey,
        id: Option<&'a str>,
        destructive: Option<&'a DestructiveAction>,
    ) -> ConfirmationInput<'a> {
        ConfirmationInput::KeyPressed {
            key,
            id,
            destructive,
        }
    }

    fn wipe_action() -> DestructiveAction {
        DestructiveAction {
            action: "Wipe clipboard history".to_owned(),
            effect: "Clears the live selection and every retained clipboard entry, including saved pins. This cannot be undone.".to_owned(),
        }
    }

    #[test]
    fn destructive_catalog_entries_are_marked_with_confirmation_text() {
        let builtins = kestrel_commands();
        let item = |id: &str| {
            builtins
                .iter()
                .find(|item| item.id == id)
                .unwrap_or_else(|| panic!("missing built-in {id}"))
        };

        let wipe = item("kestrel:wipe-clipboard")
            .destructive
            .as_ref()
            .expect("wiping history asks first");
        assert_eq!(wipe.action, "Wipe clipboard history");
        assert!(wipe.effect.contains("every retained clipboard entry"));
        assert!(
            item("kestrel:reset-command-ranking")
                .destructive
                .as_ref()
                .is_some_and(|destructive| destructive.effect.contains("pinned command")),
            "resetting command ranking asks first"
        );
        let trash = item(&format!(
            "kestrel:toggle:{}",
            kestrel_platform::quick_toggles::QuickToggleId::EmptyTrash.feature_id()
        ));
        assert!(trash.destructive.is_some(), "emptying Trash asks first");
        let bluetooth_toggle = format!(
            "kestrel:toggle:{}",
            kestrel_platform::quick_toggles::QuickToggleId::Bluetooth.feature_id()
        );
        for safe in [
            "kestrel:refresh",
            "kestrel:clear-selection",
            "kestrel:clean-link",
            "kestrel:microphone_toggle",
            "kestrel:speed_test",
            bluetooth_toggle.as_str(),
        ] {
            assert!(
                item(safe).destructive.is_none(),
                "{safe} runs without a confirmation"
            );
        }
    }

    #[test]
    fn non_destructive_bar_activations_run_immediately() {
        let mut state = ConfirmationState::default();
        assert_eq!(
            state.feed(ConfirmationInput::Activated {
                id: "kestrel:refresh",
                destructive: None,
            }),
            ConfirmationOutcome::Run("kestrel:refresh".to_owned())
        );
        assert_eq!(
            state.feed(press(ConfirmKey::Return, Some("kestrel:refresh"), None)),
            ConfirmationOutcome::Run("kestrel:refresh".to_owned())
        );
        assert!(!state.is_confirming());
    }

    #[test]
    fn held_return_never_confirms_and_a_fresh_press_runs_once() {
        let action = wipe_action();
        let mut state = ConfirmationState::default();
        assert_eq!(
            state.feed(press(
                ConfirmKey::Return,
                Some("kestrel:wipe-clipboard"),
                Some(&action)
            )),
            ConfirmationOutcome::Ask {
                id: "kestrel:wipe-clipboard".to_owned(),
                destructive: action.clone(),
            }
        );
        assert!(state.is_confirming());

        for _ in 0..3 {
            assert_eq!(
                state.feed(press(
                    ConfirmKey::Return,
                    Some("kestrel:wipe-clipboard"),
                    Some(&action)
                )),
                ConfirmationOutcome::Ignored,
                "repeats while Return stays down are ignored"
            );
            assert!(state.is_confirming());
        }

        assert_eq!(
            state.feed(ConfirmationInput::KeyReleased(ConfirmKey::Return)),
            ConfirmationOutcome::Ignored
        );
        assert!(state.is_confirming(), "releasing confirms nothing");
        assert_eq!(
            state.feed(press(
                ConfirmKey::Return,
                Some("kestrel:wipe-clipboard"),
                Some(&action)
            )),
            ConfirmationOutcome::Run("kestrel:wipe-clipboard".to_owned())
        );
        assert!(!state.is_confirming());
        assert_eq!(
            state.feed(ConfirmationInput::ConfirmClicked),
            ConfirmationOutcome::Ignored,
            "the confirmation is gone after running once"
        );
    }

    #[test]
    fn keypad_enter_follows_the_same_release_then_fresh_press_rule() {
        let action = wipe_action();
        let mut state = ConfirmationState::default();
        assert!(matches!(
            state.feed(press(
                ConfirmKey::KeypadEnter,
                Some("kestrel:wipe-clipboard"),
                Some(&action)
            )),
            ConfirmationOutcome::Ask { .. }
        ));
        assert_eq!(
            state.feed(press(
                ConfirmKey::KeypadEnter,
                Some("kestrel:wipe-clipboard"),
                Some(&action)
            )),
            ConfirmationOutcome::Ignored
        );
        assert_eq!(
            state.feed(ConfirmationInput::KeyReleased(ConfirmKey::KeypadEnter)),
            ConfirmationOutcome::Ignored
        );
        assert_eq!(
            state.feed(press(
                ConfirmKey::KeypadEnter,
                Some("kestrel:wipe-clipboard"),
                Some(&action)
            )),
            ConfirmationOutcome::Run("kestrel:wipe-clipboard".to_owned())
        );
    }

    #[test]
    fn clicking_confirm_runs_the_action_once() {
        let action = wipe_action();
        let mut state = ConfirmationState::default();
        assert!(matches!(
            state.feed(ConfirmationInput::Activated {
                id: "kestrel:wipe-clipboard",
                destructive: Some(&action),
            }),
            ConfirmationOutcome::Ask { .. }
        ));
        assert_eq!(
            state.feed(ConfirmationInput::ConfirmClicked),
            ConfirmationOutcome::Run("kestrel:wipe-clipboard".to_owned())
        );
        assert_eq!(
            state.feed(ConfirmationInput::ConfirmClicked),
            ConfirmationOutcome::Ignored
        );
        assert!(!state.is_confirming());
    }

    #[test]
    fn cancel_escape_query_change_close_and_focus_loss_never_run() {
        let action = wipe_action();
        assert_eq!(
            ConfirmationState::default().feed(ConfirmationInput::Escape),
            ConfirmationOutcome::PassThrough,
            "Escape closes the bar when no confirmation is open"
        );
        for input in [
            ConfirmationInput::CancelClicked,
            ConfirmationInput::Escape,
            ConfirmationInput::QueryChanged,
            ConfirmationInput::FocusLost,
            ConfirmationInput::Closed,
        ] {
            let mut state = ConfirmationState::default();
            assert!(matches!(
                state.feed(ConfirmationInput::Activated {
                    id: "kestrel:wipe-clipboard",
                    destructive: Some(&action),
                }),
                ConfirmationOutcome::Ask { .. }
            ));
            let label = format!("{input:?}");
            assert_eq!(
                state.feed(input),
                ConfirmationOutcome::Cancelled,
                "{label} closes the confirmation"
            );
            assert!(!state.is_confirming());
            assert_eq!(
                state.feed(ConfirmationInput::ConfirmClicked),
                ConfirmationOutcome::Ignored,
                "{label} leaves nothing to confirm"
            );
            assert_eq!(
                state.feed(press(
                    ConfirmKey::Return,
                    Some("kestrel:wipe-clipboard"),
                    Some(&action)
                )),
                ConfirmationOutcome::Ask {
                    id: "kestrel:wipe-clipboard".to_owned(),
                    destructive: action.clone(),
                },
                "{label} runs nothing; a later activation asks again"
            );
        }

        // Losing focus while Return is held clears the key-down state.
        let mut held = ConfirmationState::default();
        assert!(matches!(
            held.feed(press(
                ConfirmKey::Return,
                Some("kestrel:wipe-clipboard"),
                Some(&action)
            )),
            ConfirmationOutcome::Ask { .. }
        ));
        assert_eq!(
            held.feed(ConfirmationInput::FocusLost),
            ConfirmationOutcome::Cancelled
        );
        assert!(matches!(
            held.feed(press(
                ConfirmKey::Return,
                Some("kestrel:wipe-clipboard"),
                Some(&action)
            )),
            ConfirmationOutcome::Ask { .. }
        ));
    }
}
