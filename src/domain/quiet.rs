use super::types::AppSettings;

const HALF_HOUR: u64 = 30 * 60;

/// What the do not disturb menus offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietChoice {
    UntilTurnedOff,
    HalfHour,
    Hour,
    UntilTomorrow,
    Off,
}

impl QuietChoice {
    pub const ON: [Self; 4] = [
        Self::UntilTurnedOff,
        Self::HalfHour,
        Self::Hour,
        Self::UntilTomorrow,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::UntilTurnedOff => "Until turned off",
            Self::HalfHour => "For 30 minutes",
            Self::Hour => "For 1 hour",
            Self::UntilTomorrow => "Until tomorrow 08:00",
            Self::Off => "Turn off",
        }
    }
}

// All times are Unix times in seconds.
impl AppSettings {
    pub fn set_quiet(&mut self, choice: QuietChoice, now: u64, tomorrow_morning: u64) {
        self.do_not_disturb = choice != QuietChoice::Off;
        self.do_not_disturb_until = match choice {
            QuietChoice::UntilTurnedOff | QuietChoice::Off => None,
            QuietChoice::HalfHour => Some(now + HALF_HOUR),
            QuietChoice::Hour => Some(now + 2 * HALF_HOUR),
            QuietChoice::UntilTomorrow => Some(tomorrow_morning),
        };
    }

    pub fn is_quiet(&self, now: u64) -> bool {
        self.do_not_disturb && self.do_not_disturb_until.is_none_or(|end| now < end)
    }

    /// Turns do not disturb off if its time is over, and returns whether it did.
    pub fn end_elapsed_quiet(&mut self, now: u64) -> bool {
        let elapsed = self.do_not_disturb && !self.is_quiet(now);
        if elapsed {
            self.set_quiet(QuietChoice::Off, now, now);
        }
        elapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;
    const TOMORROW: u64 = NOW + 50_000;

    fn after(choice: QuietChoice) -> AppSettings {
        let mut settings = AppSettings::default();
        settings.set_quiet(choice, NOW, TOMORROW);
        settings
    }

    #[test]
    fn each_choice_lasts_as_long_as_it_says() {
        let ends = [
            (QuietChoice::HalfHour, NOW + 1_800),
            (QuietChoice::Hour, NOW + 3_600),
            (QuietChoice::UntilTomorrow, TOMORROW),
        ];
        for (choice, end) in ends {
            let settings = after(choice);
            assert!(settings.is_quiet(NOW), "{choice:?}");
            assert!(settings.is_quiet(end - 1), "{choice:?}");
            assert!(!settings.is_quiet(end), "{choice:?}");
        }
        assert!(after(QuietChoice::UntilTurnedOff).is_quiet(u64::MAX));
    }

    #[test]
    fn a_new_choice_replaces_the_previous_one() {
        let mut settings = after(QuietChoice::Hour);
        settings.set_quiet(QuietChoice::UntilTurnedOff, NOW, TOMORROW);
        assert!(settings.is_quiet(NOW + 3_600));
        settings.set_quiet(QuietChoice::Off, NOW, TOMORROW);
        assert_eq!(settings, AppSettings::default());
    }

    #[test]
    fn only_an_elapsed_pause_is_ended() {
        let mut timed = after(QuietChoice::HalfHour);
        assert!(!timed.end_elapsed_quiet(NOW + 1_799));
        assert!(timed.is_quiet(NOW));
        assert!(timed.end_elapsed_quiet(NOW + 90_000));
        assert_eq!(timed, AppSettings::default());
        assert!(!timed.end_elapsed_quiet(NOW + 90_000));
        assert!(!after(QuietChoice::UntilTurnedOff).end_elapsed_quiet(u64::MAX));
    }
}
