use std::time::{Duration, SystemTime, UNIX_EPOCH};

use omnifetch_core::OmniError;

/// Time-of-day window in UTC minutes (`0..1440`) during which scheduled tasks may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleWindow {
    pub start_minute_of_day: u16,
    pub end_minute_of_day: u16,
}

impl ScheduleWindow {
    pub fn new(
        start_hour: u8,
        start_min: u8,
        end_hour: u8,
        end_min: u8,
    ) -> Result<Self, OmniError> {
        if start_hour >= 24 || end_hour >= 24 || start_min >= 60 || end_min >= 60 {
            return Err(OmniError::InvalidInput {
                reason: "invalid schedule hour/minute".into(),
            });
        }
        Ok(Self {
            start_minute_of_day: u16::from(start_hour) * 60 + u16::from(start_min),
            end_minute_of_day: u16::from(end_hour) * 60 + u16::from(end_min),
        })
    }

    /// Returns `true` if `minute_of_day` (`0..1440`) falls inside the window,
    /// handling overnight wrap-around windows (e.g. `23:00` to `06:00`).
    pub fn is_active_at(self, minute_of_day: u16) -> bool {
        let m = minute_of_day % 1440;
        if self.start_minute_of_day <= self.end_minute_of_day {
            m >= self.start_minute_of_day && m < self.end_minute_of_day
        } else {
            m >= self.start_minute_of_day || m < self.end_minute_of_day
        }
    }

    /// Returns how long to wait until `start_minute_of_day` if currently outside the window.
    pub fn delay_until_active(self, current_minute_of_day: u16) -> Duration {
        if self.is_active_at(current_minute_of_day) {
            return Duration::ZERO;
        }
        let m = current_minute_of_day % 1440;
        let diff_mins = if m < self.start_minute_of_day {
            self.start_minute_of_day - m
        } else {
            (1440 - m) + self.start_minute_of_day
        };
        Duration::from_secs(u64::from(diff_mins) * 60)
    }
}

/// Returns the current UTC minute of day (`0..1440`).
pub fn current_utc_minute_of_day() -> u16 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    ((secs / 60) % 1440) as u16
}

/// Post-queue OS power action triggered after all scheduled tasks finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    None,
    Sleep,
    Shutdown,
}

/// Executes a post-queue OS power action on macOS or Windows 11.
pub fn execute_power_action(action: PowerAction) -> Result<(), OmniError> {
    match action {
        PowerAction::None => Ok(()),
        PowerAction::Sleep => {
            #[cfg(target_os = "macos")]
            {
                std::process::Command::new("pmset")
                    .arg("sleepnow")
                    .spawn()?;
            }
            #[cfg(target_os = "windows")]
            {
                std::process::Command::new("rundll32.exe")
                    .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                    .spawn()?;
            }
            Ok(())
        }
        PowerAction::Shutdown => {
            #[cfg(target_os = "macos")]
            {
                std::process::Command::new("osascript")
                    .args(["-e", "tell application \"System Events\" to shut down"])
                    .spawn()?;
            }
            #[cfg(target_os = "windows")]
            {
                std::process::Command::new("shutdown")
                    .args(["/s", "/t", "30"])
                    .spawn()?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::ScheduleWindow;

    #[test]
    fn handles_daytime_and_overnight_schedule_windows() {
        let daytime = ScheduleWindow::new(9, 0, 17, 0).expect("daytime");
        assert!(daytime.is_active_at(10 * 60));
        assert!(!daytime.is_active_at(18 * 60));
        assert_eq!(
            daytime.delay_until_active(8 * 60),
            Duration::from_secs(60 * 60)
        );

        let overnight = ScheduleWindow::new(23, 0, 6, 0).expect("overnight");
        assert!(overnight.is_active_at(23 * 60 + 30));
        assert!(overnight.is_active_at(2 * 60));
        assert!(!overnight.is_active_at(12 * 60));
        assert_eq!(
            overnight.delay_until_active(22 * 60),
            Duration::from_secs(60 * 60)
        );
    }
}
