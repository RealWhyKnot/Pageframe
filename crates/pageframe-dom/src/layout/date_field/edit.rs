use super::{
    Kind, MONTHS, Part, YEAR_MAX, days_in_month, field, parse_date, parse_month, parse_time,
    parse_week, weeks_in_year, year_text,
};
use keyboard_types::{Key, NamedKey};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Month,
    MonthName,
    Day,
    Year,
    Week,
    Hour,
    Minute,
    Second,
    Millis,
    Period,
}
use Unit::{Day, Hour, Millis, Minute, Month, MonthName, Period, Second, Week, Year};

#[derive(Clone, Debug, Default)]
pub(crate) struct Edit {
    pub(super) kind: Kind,
    step: Option<f64>,
    pub(super) fields: Vec<(Unit, Option<u32>)>,
    pub(super) picker: Option<super::picker::Picker>,
    pub(crate) current: usize,
    typed: String,
}

impl Edit {
    pub(crate) fn close(&mut self) {
        self.picker = None;
        self.select(0);
    }

    pub(super) fn parse(kind: Kind, value: &str, step: Option<f64>) -> Self {
        let mut fields = Vec::new();
        let mut add = |unit, number| fields.push((unit, number));
        let (date, time) = match kind {
            Kind::Date => (parse_date(value), None),
            Kind::Time => (None, parse_time(value)),
            Kind::DateTime => value
                .split_once(['T', ' '])
                .and_then(|(day, time_part)| {
                    Some((Some(parse_date(day)?), Some(parse_time(time_part)?)))
                })
                .unwrap_or_default(),
            Kind::Month => {
                let month = parse_month(value);
                add(MonthName, month.map(|(_, month_num)| month_num));
                add(Year, month.map(|(year, _)| year));
                (None, None)
            }
            Kind::Week => {
                let week = parse_week(value);
                add(Week, week.map(|(_, week_num)| week_num));
                add(Year, week.map(|(year, _)| year));
                (None, None)
            }
        };
        if matches!(kind, Kind::Date | Kind::DateTime) {
            add(Month, date.map(|(_, month_num, _)| month_num));
            add(Day, date.map(|(_, _, day)| day));
            add(Year, date.map(|(year, _, _)| year));
        }
        if matches!(kind, Kind::DateTime | Kind::Time) {
            let time = time.as_ref();
            let seconds = step.unwrap_or(60.0);
            let ms = seconds.fract() != 0.0
                || time
                    .is_some_and(|time_part| time_part.millisecond.is_some_and(|value| value != 0));
            add(
                Hour,
                time.map(|time_part| match time_part.hour % 12 {
                    0 => 12,
                    hour => hour,
                }),
            );
            add(Minute, time.map(|time_part| time_part.minute));
            if ms || seconds % 60.0 != 0.0 || time.is_some_and(|time_part| time_part.second != 0) {
                add(Second, time.map(|time_part| time_part.second));
            }
            if ms {
                add(
                    Millis,
                    time.map(|time_part| time_part.millisecond.unwrap_or(0)),
                );
            }
            add(Period, time.map(|time_part| time_part.hour / 12));
        }
        Self {
            kind,
            step,
            fields,
            ..Self::default()
        }
    }

    pub(super) fn matches(&self, kind: Kind, value: &str, step: Option<f64>) -> bool {
        self.kind == kind
            && self.step == step
            && (self.value() == value
                || (!value.is_empty() && Self::parse(kind, value, step).fields == self.fields))
    }
    pub(super) fn parts(&self) -> Vec<Part> {
        let mut parts = Vec::with_capacity(self.fields.len() * 2);
        let mut before = "";
        for (index, &(unit, number)) in self.fields.iter().enumerate() {
            if unit == Week {
                parts.push(Part::Text("Week "));
            } else if !before.is_empty() {
                parts.push(Part::Text(before));
            }
            let pair = number.map(|number| format!("{number:02}"));
            parts.push(match unit {
                Month => field(pair, "mm", &["12"]),
                Day => field(pair, "dd", &["31"]),
                Year => field(
                    number.map(year_text),
                    if matches!(self.kind, Kind::Week | Kind::Month) {
                        "----"
                    } else {
                        "yyyy"
                    },
                    &[YEAR_MAX],
                ),
                MonthName => field(
                    number
                        .and_then(|month_num| usize::try_from(month_num).ok()?.checked_sub(1))
                        .and_then(|index| MONTHS.get(index))
                        .map(|name| (*name).to_owned()),
                    "---------",
                    &MONTHS,
                ),
                Week => field(pair, "--", &["53"]),
                Hour => field(pair, "--", &["12"]),
                Minute | Second => field(pair, "--", &["59"]),
                Millis => field(number.map(|value| format!("{value:03}")), "---", &["999"]),
                Period => field(
                    number.map(|value| if value == 0 { "AM" } else { "PM" }.to_owned()),
                    "--",
                    &["AM", "PM"],
                ),
            });
            before = match unit {
                Month | Day => "/",
                Week => ", ",
                Hour | Minute => ":",
                Second => ".",
                _ => " ",
            };
            if matches!(self.fields.get(index + 1), Some((Period, _))) {
                before = " ";
            }
        }
        parts
    }
    pub(super) fn get(&self, unit: Unit) -> Option<u32> {
        self.fields
            .iter()
            .find(|(key_unit, _)| *key_unit == unit)?
            .1
    }
    pub(crate) fn value(&self) -> String {
        self.serialize().unwrap_or_default()
    }
    fn serialize(&self) -> Option<String> {
        for dependent in [Day, Week] {
            if self
                .get(dependent)
                .is_some_and(|number| number > self.limits(dependent).1)
            {
                return None;
            }
        }
        let mut text = match self.kind {
            Kind::Date | Kind::DateTime => format!(
                "{:04}-{:02}-{:02}",
                self.get(Year)?,
                self.get(Month)?,
                self.get(Day)?
            ),
            Kind::Week => format!("{:04}-W{:02}", self.get(Year)?, self.get(Week)?),
            Kind::Month => format!("{:04}-{:02}", self.get(Year)?, self.get(MonthName)?),
            Kind::Time => String::new(),
        };
        if matches!(self.kind, Kind::DateTime | Kind::Time) {
            if self.kind == Kind::DateTime {
                text.push('T');
            }
            let hour = self.get(Hour)? % 12 + self.get(Period)? * 12;
            let _ = write!(text, "{hour:02}:{:02}", self.get(Minute)?);
            for &(unit, value) in &self.fields {
                match unit {
                    Second => {
                        let _ = write!(text, ":{:02}", value?);
                    }
                    Millis => {
                        let _ = write!(text, ".{:03}", value?);
                    }
                    _ => {}
                }
            }
        }
        Some(text)
    }
    pub(super) fn limits(&self, unit: Unit) -> (u32, u32) {
        match unit {
            Year => (1, 275_760),
            Month | MonthName | Hour => (1, 12),
            Day => (
                1,
                days_in_month(self.get(Year).unwrap_or(2000), self.get(Month).unwrap_or(1)),
            ),
            Week => (1, self.get(Year).map_or(53, weeks_in_year)),
            Minute | Second => (0, 59),
            Millis => (0, 999),
            Period => (0, 1),
        }
    }
    pub(super) fn select(&mut self, idx: usize) {
        self.typed.clear();
        self.current = idx.min(self.fields.len().saturating_sub(1));
    }
    pub(super) fn last(&self) -> usize {
        self.fields.len().saturating_sub(1)
    }
    fn set(&mut self, number: Option<u32>) {
        let unit = self.fields[self.current].0;
        self.fields[self.current].1 = number;
        if unit == Month || unit == Year && !(1..4).contains(&self.typed.len()) {
            for dependent in [Day, Week] {
                let (_, max) = self.limits(dependent);
                if let Some((_, Some(value))) = self
                    .fields
                    .iter_mut()
                    .find(|(key_unit, _)| *key_unit == dependent)
                {
                    *value = (*value).min(max);
                }
            }
        }
    }
    pub(super) fn key(&mut self, key: &Key, back: bool) -> bool {
        let Some(&(unit, number)) = self.fields.get(self.current) else {
            return false;
        };
        let (min, max) = self.limits(unit);
        match key {
            Key::Named(NamedKey::Tab) => {
                if (back && self.current == 0) || (!back && self.current == self.last()) {
                    self.typed.clear();
                    return false;
                }
                self.select(if back {
                    self.current - 1
                } else {
                    self.current + 1
                });
            }
            Key::Named(NamedKey::ArrowLeft) => self.select(self.current.saturating_sub(1)),
            Key::Named(NamedKey::ArrowRight) => self.select(self.current + 1),
            Key::Named(NamedKey::Delete | NamedKey::Backspace) => {
                self.typed.clear();
                self.set(None);
            }
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) => {
                self.typed.clear();
                let up = key == &Key::Named(NamedKey::ArrowUp);
                self.set(Some(match (up, number) {
                    (true, Some(value)) if value < max => value + 1,
                    (false, Some(value)) if value > min => value - 1,
                    (true, _) => min,
                    (false, _) => max,
                }));
            }
            Key::Character(character) if unit == Period => {
                let value = match character.as_str() {
                    "a" | "A" => 0,
                    "p" | "P" => 1,
                    _ => return false,
                };
                self.set(Some(value));
                self.select(self.current + 1);
            }
            Key::Character(character)
                if character.len() == 1 && character.as_bytes()[0].is_ascii_digit() =>
            {
                self.typed.push_str(character);
                let mut value = self.typed.parse::<u32>().unwrap_or(0);
                if value > max {
                    value %= 10;
                    self.typed.clone_from(character);
                }
                self.set((value >= min).then_some(value));
                let width = match unit {
                    Year => 4,
                    Millis => 3,
                    _ => 2,
                };
                if self.typed.len() >= width || value * 10 > max {
                    self.select(self.current + 1);
                }
            }
            Key::Character(character)
                if matches!(character.as_str(), "/" | ":" | "." | "-" | " ") =>
            {
                self.select(self.current + 1);
            }
            _ => return false,
        }
        true
    }
}
