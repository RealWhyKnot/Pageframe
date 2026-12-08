#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    Idle,
    Running,
    Paused,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlaybackCommand {
    Play,
    Pause,
    Finish,
    Reverse,
    UpdateRate(f64),
    SetCurrentTime(f64),
    SetStartTime(Option<f64>),
    Persist,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Playback {
    pub(crate) start_time: Option<f64>,
    pub(crate) hold_time: Option<f64>,
    pub(crate) rate: f64,
}

impl Playback {
    pub(crate) fn current_time(&self, now: f64, end: f64) -> Option<f64> {
        if let Some(hold) = self.hold_time {
            return Some(hold);
        }
        let raw = (now - self.start_time?) * self.rate;
        Some(if self.rate > 0.0 && raw >= end {
            end
        } else if self.rate < 0.0 && raw <= 0.0 {
            0.0
        } else {
            raw
        })
    }

    pub(crate) fn play_state(&self, now: f64, end: f64) -> PlayState {
        let Some(current) = self.current_time(now, end) else {
            return PlayState::Idle;
        };
        if self.start_time.is_none() {
            PlayState::Paused
        } else if self.is_past_limit(current, end) {
            PlayState::Finished
        } else {
            PlayState::Running
        }
    }

    fn is_past_limit(&self, time: f64, end: f64) -> bool {
        (self.rate > 0.0 && time >= end) || (self.rate < 0.0 && time <= 0.0)
    }

    fn set_current(&mut self, now: f64, time: f64, end: f64) {
        if self.start_time.is_none() {
            self.hold_time = Some(time);
        } else if self.rate == 0.0 {
            self.hold_time = Some(time);
            self.start_time = Some(now);
        } else {
            self.start_time = Some(now - time / self.rate);
            self.hold_time = self.is_past_limit(time, end).then_some(time);
        }
    }

    fn run_from(&mut self, now: f64, seek: f64) {
        if self.rate == 0.0 {
            self.hold_time = Some(seek);
            self.start_time = Some(now);
        } else {
            self.hold_time = None;
            self.start_time = Some(now - seek / self.rate);
        }
    }

    fn play(&mut self, now: f64, end: f64) -> Result<(), &'static str> {
        let current = self.current_time(now, end);
        let seek = if self.rate > 0.0 {
            current
                .filter(|time| *time >= 0.0 && *time < end)
                .unwrap_or(0.0)
        } else if self.rate < 0.0 {
            match current.filter(|time| *time > 0.0 && *time <= end) {
                Some(time) => time,
                None if end.is_infinite() => {
                    return Err("Cannot play a reversed animation with an infinite end time");
                }
                None => end,
            }
        } else {
            current.unwrap_or(0.0)
        };
        self.run_from(now, seek);
        Ok(())
    }

    fn pause(&mut self, now: f64, end: f64) -> Result<(), &'static str> {
        let seek = match self.current_time(now, end) {
            Some(time) => time,
            None if self.rate >= 0.0 => 0.0,
            None if end.is_infinite() => {
                return Err("Cannot pause a reversed animation with an infinite end time");
            }
            None => end,
        };
        self.hold_time = Some(seek);
        self.start_time = None;
        Ok(())
    }

    fn finish(&mut self, now: f64, end: f64) -> Result<(), &'static str> {
        if self.rate == 0.0 {
            return Err("Cannot finish an animation with a playback rate of 0");
        }
        if self.rate > 0.0 && end.is_infinite() {
            return Err("Cannot finish an animation with an infinite end time");
        }
        let limit = if self.rate > 0.0 { end } else { 0.0 };
        self.hold_time = None;
        self.start_time = Some(now - limit / self.rate);
        Ok(())
    }

    fn reverse(&mut self, now: f64, end: f64) -> Result<(), &'static str> {
        let previous = *self;
        self.rate = -self.rate;
        self.play(now, end).inspect_err(|_| *self = previous)
    }

    fn update_rate(&mut self, now: f64, rate: f64, end: f64) {
        let current = self.current_time(now, end);
        self.rate = rate;
        if let Some(time) = current {
            self.set_current(now, time, end);
        }
    }

    fn set_start(&mut self, now: f64, start: Option<f64>, end: f64) {
        let current = self.current_time(now, end);
        if let Some(start) = start {
            self.start_time = Some(start);
            self.hold_time = (self.rate == 0.0).then(|| current.unwrap_or(0.0));
        } else {
            self.start_time = None;
            self.hold_time = current;
        }
    }

    pub(crate) fn apply(
        &mut self,
        command: PlaybackCommand,
        now: f64,
        end: f64,
    ) -> Result<(), &'static str> {
        match command {
            PlaybackCommand::Play => self.play(now, end),
            PlaybackCommand::Pause => self.pause(now, end),
            PlaybackCommand::Finish => self.finish(now, end),
            PlaybackCommand::Reverse => self.reverse(now, end),
            PlaybackCommand::UpdateRate(rate) => {
                self.update_rate(now, rate, end);
                Ok(())
            }
            PlaybackCommand::SetCurrentTime(time) => {
                self.set_current(now, time, end);
                Ok(())
            }
            PlaybackCommand::SetStartTime(start) => {
                self.set_start(now, start, end);
                Ok(())
            }
            PlaybackCommand::Persist => Ok(()),
        }
    }
}
