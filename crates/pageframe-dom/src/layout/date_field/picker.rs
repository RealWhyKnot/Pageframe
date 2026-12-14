use super::edit::{Edit, Unit};
use super::{Kind, days_in_month, weekday_of_january_first};
use Unit::{Day, Hour, Millis, Minute, Month, MonthName, Period, Second, Week, Year};

#[derive(Clone, Copy, Debug)]
pub(super) struct Picker {
    pub year: u32,
    pub month: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    None,
    Page(bool),
    Value(Unit, u32),
    Clear,
    Today,
    Done,
}
fn now() -> (u32, u32, u32, u32, u32, (u32, u32)) {
    let current = jiff::ZonedDateTime::now();
    let part = |value: i8| u32::from(value.unsigned_abs());
    let week = current.date().iso_week_date();
    (
        u32::from(current.year().unsigned_abs()),
        part(current.month()),
        part(current.day()),
        part(current.hour()),
        part(current.minute()),
        (u32::from(week.year().unsigned_abs()), part(week.week())),
    )
}
pub(super) fn first_weekday(year: u32, month: u32) -> u32 {
    (weekday_of_january_first(year)
        + (1..month)
            .map(|part| days_in_month(year, part))
            .sum::<u32>())
        % 7
}
impl Edit {
    pub(super) fn toggle_picker(&mut self) {
        if self.picker.take().is_some() {
            return;
        }
        let (year, month, ..) = now();
        self.picker = Some(Picker {
            year: self.get(Year).unwrap_or(year),
            month: self
                .get(Month)
                .or_else(|| self.get(MonthName))
                .unwrap_or(month),
        });
    }
    fn assign(&mut self, unit: Unit, value: u32) {
        if let Some(entry) = self.fields.iter_mut().find(|item| item.0 == unit) {
            entry.1 = Some(value);
        }
    }
    fn shift(&mut self, mut cursor: Picker, forward: bool) {
        if matches!(self.kind, Kind::Month | Kind::Week) {
            cursor.year = if forward {
                (cursor.year + 1).min(275_760)
            } else {
                cursor.year.saturating_sub(1).max(1)
            };
        } else if forward && cursor.month < 12 {
            cursor.month += 1;
        } else if !forward && cursor.month > 1 {
            cursor.month -= 1;
        } else if forward && cursor.year < 275_760 {
            cursor.year += 1;
            cursor.month = 1;
        } else if !forward && cursor.year > 1 {
            cursor.year -= 1;
            cursor.month = 12;
        }
        self.picker = Some(cursor);
    }
    pub(super) fn choose(&mut self, choice: Choice) {
        let Some(cursor) = self.picker else { return };
        self.select(self.current);
        match choice {
            Choice::None => {}
            Choice::Done => self.picker = None,
            Choice::Clear => {
                for (_, value) in &mut self.fields {
                    *value = None;
                }
                self.picker = None;
            }
            Choice::Page(forward) => self.shift(cursor, forward),
            Choice::Today => {
                let (year, month, day, hour, minute, week) = now();
                for (unit, value) in &mut self.fields {
                    *value = Some(match unit {
                        Year if self.kind == Kind::Week => week.0,
                        Year => year,
                        Month | MonthName => month,
                        Day => day,
                        Week => week.1,
                        Hour => (hour + 11) % 12 + 1,
                        Minute => minute,
                        Second | Millis => 0,
                        Period => hour / 12,
                    });
                }
                self.picker = None;
            }
            Choice::Value(unit, number) => {
                if matches!(unit, Day | MonthName | Week) {
                    self.assign(Year, cursor.year);
                    self.assign(Month, cursor.month);
                }
                self.assign(unit, number);
                for (slot, value) in &mut self.fields {
                    if value.is_none() {
                        *value = Some(match slot {
                            Year => cursor.year,
                            Month | MonthName => cursor.month,
                            Week | Day => 1,
                            Hour => 12,
                            Minute | Second | Millis | Period => 0,
                        });
                    }
                }
                if !matches!(self.kind, Kind::Time | Kind::DateTime) {
                    self.picker = None;
                }
            }
        }
    }
}
