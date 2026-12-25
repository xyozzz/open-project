use chrono::{DateTime, Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::{CalendarId, Error, Time};

const DAY: i64 = 24 * 60;
const YEARS_BEFORE: i64 = 20;
const YEARS_AFTER: i64 = 80;

/// A stretch of work within one day, in minutes after midnight. `end` may be 1440.
/// Split a night shift into one part before midnight and one after.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shift {
    pub start: u16,
    pub end: u16,
}

/// Replaces the normal week on these dates (inclusive). No shifts means a holiday.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Exception {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub shifts: Vec<Shift>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Calendar {
    pub name: String,
    /// Monday first.
    pub week: [Vec<Shift>; 7],
    /// Where two cover the same date, the later one in the list wins.
    pub exceptions: Vec<Exception>,
    /// Minutes in "1 day" when showing or typing durations.
    pub day_minutes: u32,
}

impl Calendar {
    /// Monday to Friday, 08:00-12:00 and 13:00-17:00.
    pub fn standard() -> Self {
        let day = vec![Shift { start: 480, end: 720 }, Shift { start: 780, end: 1020 }];
        Calendar {
            name: "Standard week".into(),
            week: std::array::from_fn(|d| if d < 5 { day.clone() } else { vec![] }),
            exceptions: vec![],
            day_minutes: 480,
        }
    }

    /// Every minute of every day, such as for concrete curing.
    pub fn continuous() -> Self {
        Calendar {
            name: "24 hours".into(),
            week: std::array::from_fn(|_| vec![Shift { start: 0, end: 1440 }]),
            exceptions: vec![],
            day_minutes: 1440,
        }
    }

    /// Working minutes between two moments. Nothing if they are the wrong way round.
    pub fn work_between(&self, from: Time, to: Time) -> i64 {
        let (from, to) = (to_minutes(from), to_minutes(to));
        let mut total = 0;
        for day in from.div_euclid(DAY)..=to.div_euclid(DAY) {
            let midnight = day * DAY;
            for s in self.shifts_on(from_minutes(midnight).date()) {
                let start = from.max(midnight + s.start as i64);
                let end = to.min(midnight + s.end as i64);
                total += (end - start).max(0);
            }
        }
        total
    }

    /// The work on one date, after any exception.
    pub fn shifts_on(&self, date: NaiveDate) -> &[Shift] {
        match self.exceptions.iter().rev().find(|e| (e.from..=e.to).contains(&date)) {
            Some(e) => &e.shifts,
            None => &self.week[date.weekday().num_days_from_monday() as usize],
        }
    }
}

pub(crate) fn to_minutes(t: Time) -> i64 {
    t.and_utc().timestamp().div_euclid(60)
}

pub(crate) fn from_minutes(m: i64) -> Time {
    DateTime::from_timestamp(m * 60, 0).expect("checked against the calendar range").naive_utc()
}

/// A calendar turned into a running total of working minutes, so that all date
/// arithmetic is adding to that total and looking the answer up.
///
/// One total can match many moments: Friday 17:00, all weekend and Monday 08:00 have
/// the same work before them. `finish_at` gives the first of these, `start_at` the last.
pub(crate) struct WorkTable<'a> {
    first_day: i64,
    /// Work done before each day, and that day's shifts.
    days: Vec<(i64, &'a [Shift])>,
    total: i64,
}

impl<'a> WorkTable<'a> {
    pub fn new(id: CalendarId, cal: &'a Calendar, project_start: Time) -> Result<Self, Error> {
        let patterns = cal.week.iter().chain(cal.exceptions.iter().map(|e| &e.shifts));
        for shifts in patterns {
            let mut last = 0;
            for s in shifts {
                if s.start < last || s.end <= s.start || s.end > 1440 {
                    return Err(Error::BadShifts(id));
                }
                last = s.end;
            }
        }
        let start_day = to_minutes(project_start).div_euclid(DAY);
        let first_day = start_day - YEARS_BEFORE * 365;
        let first_date = DateTime::from_timestamp(first_day * DAY * 60, 0)
            .ok_or(Error::DateOutOfRange)?
            .date_naive();
        let count = (YEARS_BEFORE + YEARS_AFTER) * 365;
        first_date.checked_add_days(chrono::Days::new(count as u64)).ok_or(Error::DateOutOfRange)?;

        let monday_offset = first_date.weekday().num_days_from_monday() as usize;
        let mut days: Vec<(i64, &[Shift])> =
            (0..count as usize).map(|i| (0, &cal.week[(monday_offset + i) % 7][..])).collect();
        for e in &cal.exceptions {
            let from = (e.from - first_date).num_days().clamp(0, count) as usize;
            let to = ((e.to - first_date).num_days() + 1).clamp(0, count) as usize;
            for day in days.get_mut(from..to).unwrap_or_default() {
                day.1 = &e.shifts;
            }
        }
        let mut total = 0;
        for (before, shifts) in &mut days {
            *before = total;
            total += shifts.iter().map(|s| (s.end - s.start) as i64).sum::<i64>();
        }
        if total == 0 {
            return Err(Error::NoWorkingTime(id));
        }
        Ok(WorkTable { first_day, days, total })
    }

    /// Working minutes in the table before this moment.
    pub fn work_at(&self, t: i64) -> Result<i64, Error> {
        let day = t.div_euclid(DAY) - self.first_day;
        let (before, shifts) =
            usize::try_from(day).ok().and_then(|d| self.days.get(d)).ok_or(Error::DateOutOfRange)?;
        let minute = t.rem_euclid(DAY);
        let today: i64 =
            shifts.iter().map(|s| (minute.min(s.end as i64) - s.start as i64).max(0)).sum();
        Ok(before + today)
    }

    /// First moment with this much work done: where a task finishes.
    pub fn finish_at(&self, work: i64) -> Result<i64, Error> {
        if work <= 0 || work > self.total {
            return Err(Error::DateOutOfRange);
        }
        let day = self.days.partition_point(|d| d.0 < work) - 1;
        let mut left = work - self.days[day].0;
        for s in self.days[day].1 {
            let len = (s.end - s.start) as i64;
            if left <= len {
                return Ok((self.first_day + day as i64) * DAY + s.start as i64 + left);
            }
            left -= len;
        }
        unreachable!("the day holds the remaining work")
    }

    /// Last moment with this much work done: where the next task starts.
    pub fn start_at(&self, work: i64) -> Result<i64, Error> {
        if work < 0 || work >= self.total {
            return Err(Error::DateOutOfRange);
        }
        let day = self.days.partition_point(|d| d.0 <= work) - 1;
        let mut left = work - self.days[day].0;
        for s in self.days[day].1 {
            let len = (s.end - s.start) as i64;
            if left < len {
                return Ok((self.first_day + day as i64) * DAY + s.start as i64 + left);
            }
            left -= len;
        }
        unreachable!("the day holds the remaining work")
    }
}
