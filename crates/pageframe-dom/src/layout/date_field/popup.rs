use super::{
    BaseDocument, Edit, Kind, MONTHS, SpecialElementData, days_in_month,
    edit::Unit::{self, Day, Hour, Millis, Minute, Month, MonthName, Period, Second, Week, Year},
    picker::{Choice, Picker, first_weekday},
    weeks_in_year,
};
use pageframe_traits::events::HitResult;

pub struct DatePopup {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub cells: Vec<DateCell>,
}
pub struct DateCell {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub label: String,
    pub highlighted: bool,
    pub heading: bool,
    choice: Choice,
}
impl DatePopup {
    pub(super) fn hit(&self, pos_x: f32, pos_y: f32) -> Option<Choice> {
        let left = f64::from(pos_x) - self.left;
        let top = f64::from(pos_y) - self.top;
        if !(0.0..self.width).contains(&left) || !(0.0..self.height).contains(&top) {
            return None;
        }
        let cell = self.cells.iter().find(|cell| {
            (cell.left..cell.left + cell.width).contains(&left)
                && (cell.top..cell.top + cell.height).contains(&top)
        });
        Some(cell.map_or(Choice::None, |hit| hit.choice))
    }
    fn add(&mut self, rect: [f64; 4], label: impl Into<String>, choice: Choice, selected: bool) {
        let [left, top, width, height] = rect;
        self.cells.push(DateCell {
            left,
            top,
            width,
            height,
            label: label.into(),
            heading: matches!(choice, Choice::None | Choice::Page(_)),
            choice,
            highlighted: selected,
        });
    }
    fn calendar(&mut self, edit: &Edit, cursor: Picker, width: f64) {
        let cell = width / 7.;
        let row = self.height / 9.;
        let year = cursor.year;
        let month = cursor.month;
        let title = if matches!(edit.kind, Kind::Month | Kind::Week) {
            year.to_string()
        } else {
            format!("{} {year}", MONTHS[usize::try_from(month - 1).unwrap_or(0)])
        };
        self.add([0., 0., cell, row], "<", Choice::Page(false), false);
        self.add(
            [cell, 0., width - 2. * cell, row],
            title,
            Choice::None,
            false,
        );
        self.add(
            [width - cell, 0., cell, row],
            ">",
            Choice::Page(true),
            false,
        );
        let current = Some(year) == edit.get(Year);
        match edit.kind {
            Kind::Month => {
                for (index, name) in MONTHS.iter().enumerate() {
                    let number = u32::try_from(index).unwrap_or(0);
                    self.add(
                        [
                            f64::from(number % 3) * width / 3.,
                            row + f64::from(number / 3) * row * 1.75,
                            width / 3.,
                            row * 1.75,
                        ],
                        &name[..3],
                        Choice::Value(MonthName, number + 1),
                        current && edit.get(MonthName) == Some(number + 1),
                    );
                }
            }
            Kind::Week => {
                let col = width / 8.;
                for index in 0..weeks_in_year(year) {
                    self.add(
                        [
                            f64::from(index % 8) * col,
                            row + f64::from(index / 8) * row,
                            col,
                            row,
                        ],
                        (index + 1).to_string(),
                        Choice::Value(Week, index + 1),
                        current && edit.get(Week) == Some(index + 1),
                    );
                }
            }
            _ => {
                let current = current && Some(month) == edit.get(Month);
                for (index, weekday) in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]
                    .iter()
                    .enumerate()
                {
                    self.add(
                        [
                            f64::from(u32::try_from(index).unwrap_or(0)) * cell,
                            row,
                            cell,
                            row,
                        ],
                        *weekday,
                        Choice::None,
                        false,
                    );
                }
                let start = first_weekday(year, month);
                for day in 1..=days_in_month(year, month) {
                    let index = start + day - 1;
                    self.add(
                        [
                            f64::from(index % 7) * cell,
                            (2. + f64::from(index / 7)) * row,
                            cell,
                            row,
                        ],
                        day.to_string(),
                        Choice::Value(Day, day),
                        current && edit.get(Day) == Some(day),
                    );
                }
            }
        }
    }
    fn clock(&mut self, edit: &Edit, offset: f64, cols: u32) {
        let width = (self.width - offset) / f64::from(cols);
        let height = self.height / 9.;
        let mut left = offset;
        for &(unit, value) in &edit.fields {
            let title = match unit {
                Hour => "hr",
                Minute => "min",
                Second => "sec",
                Millis => "ms",
                Period => "",
                _ => continue,
            };
            self.add([left, 0., width, height], title, Choice::None, false);
            let (min, max) = edit.limits(unit);
            let selected = value.unwrap_or(min);
            if unit == Period {
                for period in 0..2 {
                    self.add(
                        [left, (3. + f64::from(period)) * height, width, height],
                        if period == 0 { "AM" } else { "PM" },
                        Choice::Value(Period, period),
                        period == selected,
                    );
                }
            } else {
                for index in 0u32..7 {
                    let count = max - min + 1;
                    let number = (selected - min + index + count - 3) % count + min;
                    let label = if unit == Millis {
                        format!("{number:03}")
                    } else {
                        format!("{number:02}")
                    };
                    self.add(
                        [left, f64::from(index + 1) * height, width, height],
                        label,
                        Choice::Value(unit, number),
                        number == selected,
                    );
                }
            }
            left += width;
        }
    }
    fn controls(&mut self, edit: &Edit) {
        let row = self.height / 9.;
        let clock = matches!(edit.kind, Kind::DateTime | Kind::Time);
        let width = self.width / if clock { 3. } else { 2. };
        self.add([0., 8. * row, width, row], "Clear", Choice::Clear, false);
        self.add(
            [width, 8. * row, width, row],
            if edit.kind == Kind::Time {
                "Now"
            } else {
                "Today"
            },
            Choice::Today,
            false,
        );
        if clock {
            self.add(
                [width * 2., 8. * row, width, row],
                "Done",
                Choice::Done,
                false,
            );
        }
    }
}
impl BaseDocument {
    #[must_use]
    pub fn date_popup_layout(&self) -> Option<DatePopup> {
        let node = self.get_node(self.focus_node_id?)?;
        let SpecialElementData::DateField(field) = &node.element_data()?.special_data else {
            return None;
        };
        let edit = &field.edit;
        let cursor = edit.picker?;
        if !field.indicator.visible {
            return None;
        }
        let position = node.absolute_position(0., 0.);
        let size = node.final_layout().size;
        let viewport = self.viewport();
        let scale = f64::from(viewport.scale());
        let scroll = self.viewport_scroll();
        let available_width = f64::from(viewport.window_size.0) / scale;
        let available_height = f64::from(viewport.window_size.1) / scale;
        let cols = edit
            .fields
            .iter()
            .filter(|(unit, _)| matches!(unit, Unit::Hour | Minute | Second | Millis | Period))
            .count();
        let cols = u32::try_from(cols).ok()?;
        let clock_width = f64::from(cols) * 44.;
        let calendar_width = if matches!(edit.kind, Kind::Time) {
            0.
        } else {
            252.
        };
        let desired = calendar_width + clock_width;
        let width = desired.min(available_width);
        let left = f64::from(position.x)
            .min(scroll.x + available_width - width)
            .max(scroll.x);
        let top = f64::from(position.y);
        let below = top + f64::from(size.height);
        let room = scroll.y + available_height - below;
        let above = top - scroll.y;
        let height = 243f64.min(room.max(above)).max(1.);
        let mut popup = DatePopup {
            left,
            top: if room >= height { below } else { top - height },
            width,
            height,
            cells: Vec::new(),
        };
        let offset = calendar_width * width / desired;
        if offset > 0. {
            popup.calendar(edit, cursor, offset);
        }
        if cols > 0 {
            popup.clock(edit, offset, cols);
        }
        popup.controls(edit);
        Some(popup)
    }
    pub(crate) fn date_popup_hit(&self, pos_x: f32, pos_y: f32) -> Option<HitResult> {
        let id = self.focus_node_id?;
        self.date_popup_layout()?.hit(pos_x, pos_y)?;
        let position = self.get_node(id)?.absolute_position(0., 0.);
        Some(HitResult {
            node_id: id,
            is_text: false,
            x: pos_x - position.x,
            y: pos_y - position.y,
        })
    }
}
