//! Shared session state: the journal, the clock, this machine and identity.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Wall-clock time: seconds since 1970-01-01 UTC (from the kernel's RTC).
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub unix: i64,
}

impl Clock {
    pub fn from_utc(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Clock {
        let days = days_from_civil(year as i64, month as i64, day as i64);
        Clock { unix: days * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64 }
    }
    /// Advance by whole seconds out of `ms`; true when the minute turned.
    pub fn advance_ms(&mut self, ms: &mut u32) -> bool {
        let before = self.unix.div_euclid(60);
        self.unix += (*ms / 1000) as i64;
        *ms %= 1000;
        self.unix.div_euclid(60) != before
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u8, u8) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// Time zones offered in Settings. US zones follow US daylight saving rules
/// (second Sunday of March to first Sunday of November, 2:00 local).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Zone {
    NewYork,
    Chicago,
    Denver,
    Phoenix,
    LosAngeles,
    Utc,
}

pub const ZONES: [Zone; 6] = [Zone::NewYork, Zone::Chicago, Zone::Denver, Zone::Phoenix, Zone::LosAngeles, Zone::Utc];

impl Zone {
    pub fn label(self) -> &'static str {
        match self {
            Zone::NewYork => "Eastern",
            Zone::Chicago => "Central",
            Zone::Denver => "Mountain",
            Zone::Phoenix => "Arizona",
            Zone::LosAngeles => "Pacific",
            Zone::Utc => "UTC",
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Zone::NewYork => "America/New_York",
            Zone::Chicago => "America/Chicago",
            Zone::Denver => "America/Denver",
            Zone::Phoenix => "America/Phoenix",
            Zone::LosAngeles => "America/Los_Angeles",
            Zone::Utc => "UTC",
        }
    }
    /// Standard offset from UTC in hours, and whether daylight saving applies.
    fn rule(self) -> (i64, bool) {
        match self {
            Zone::NewYork => (-5, true),
            Zone::Chicago => (-6, true),
            Zone::Denver => (-7, true),
            Zone::Phoenix => (-7, false),
            Zone::LosAngeles => (-8, true),
            Zone::Utc => (0, false),
        }
    }
    pub fn is_dst(self, unix: i64) -> bool {
        let (std, dst) = self.rule();
        if !dst {
            return false;
        }
        let (year, _, _) = civil_from_days((unix + std * 3600).div_euclid(86400));
        // Sunday on or after a date: weekday of day n is (n + 4) mod 7, 0 = Sunday.
        let sunday_on_or_after = |m: i64, d: i64| {
            let n = days_from_civil(year, m, d);
            n + (7 - (n + 4).rem_euclid(7)) % 7
        };
        let start = sunday_on_or_after(3, 8) * 86400 + 2 * 3600 - std * 3600; // 2:00 standard
        let end = sunday_on_or_after(11, 1) * 86400 + 2 * 3600 - (std + 1) * 3600; // 2:00 daylight
        unix >= start && unix < end
    }
    pub fn offset_secs(self, unix: i64) -> i64 {
        let (std, _) = self.rule();
        (std + if self.is_dst(unix) { 1 } else { 0 }) * 3600
    }
    pub fn local(self, c: Clock) -> Local {
        let t = c.unix + self.offset_secs(c.unix);
        let days = t.div_euclid(86400);
        let secs = t.rem_euclid(86400);
        let (year, month, day) = civil_from_days(days);
        Local {
            year: year as i32,
            month,
            day,
            hour: (secs / 3600) as u8,
            minute: (secs / 60 % 60) as u8,
            second: (secs % 60) as u8,
            weekday: (days + 4).rem_euclid(7) as u8,
        }
    }
}

/// Local wall-clock time in the chosen zone.
#[derive(Clone, Copy, Debug)]
pub struct Local {
    pub year: i32,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// 0 = Sunday.
    pub weekday: u8,
    /// 1..=12
    pub month: u8,
    pub day: u8,
}

impl Local {
    pub fn time(&self) -> String {
        let h = match self.hour % 12 { 0 => 12, h => h };
        alloc::format!("{}:{:02}", h, self.minute)
    }
    pub fn ampm(&self) -> &'static str {
        if self.hour < 12 { "AM" } else { "PM" }
    }
    pub fn date(&self) -> String {
        const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
        ];
        alloc::format!("{}, {} {}", DAYS[self.weekday as usize % 7], MONTHS[(self.month.max(1) as usize - 1) % 12], self.day)
    }
    pub fn greeting(&self) -> &'static str {
        match self.hour {
            5..=11 => "Good morning",
            12..=16 => "Good afternoon",
            _ => "Good evening",
        }
    }
}

/// What the kernel knows about the machine, shown in "About this machine".
#[derive(Clone, Default)]
pub struct Machine {
    pub name: String,
    pub cpu: String,
    pub memory_mib: u64,
    pub display: String,
    pub firmware: String,
    pub secure_boot: String,
    pub gpu: Vec<String>,
    pub devices: Vec<String>,
    /// Public fingerprint of this device's own key (never a secret).
    pub device_key: String,
    pub kernel: String,
    /// The machine's own log, for Settings > Boot log (and F2).
    pub log: Option<super::bootlog::LogSource>,
}

#[derive(Clone)]
pub struct Post {
    pub name: &'static str,
    pub handle: &'static str,
    pub avatar: char,
    pub tint: u8,
    pub verified: bool,
    pub ago: &'static str,
    pub topic: &'static str,
    pub mood: Option<&'static str>,
    pub title: &'static str,
    pub body: String,
    pub source: Option<&'static str>,
    pub up: i32,
    pub down: i32,
    pub comments: i32,
    pub vote: i8,
    pub feed: u8, // bit 0 for you, 1 following, 2 latest, 3 library, 4 news
}

pub struct Task {
    pub title: String,
    pub done: bool,
}

pub struct Message {
    pub mine: bool,
    pub text: String,
}

pub struct State {
    /// UTC; shown in `zone`.
    pub clock: Clock,
    pub zone: Zone,
    pub machine: Machine,
    /// Display name once signed in with a Glimmer ID passkey.
    pub glimmer_id: Option<String>,
    pub posts: Vec<Post>,
    pub tasks: Vec<Task>,
    pub moments: Vec<String>,
    /// Energy check-ins, 1..=5, oldest first; the last is today.
    pub energy: Vec<u8>,
    pub energy_today: Option<u8>,
    pub chat: Vec<Message>,
    pub coins: u32,
    pub active_days: u32,
    pub habits: Vec<(String, [bool; 7])>,
}

fn s(v: &str) -> String {
    String::from(v)
}

impl State {
    pub fn new(clock: Clock, machine: Machine) -> State {
        State {
            clock,
            zone: Zone::NewYork,
            machine,
            glimmer_id: None,
            posts: vec![
                Post {
                    name: "Glimmer", handle: "@glimmer", avatar: '*', tint: 0, verified: true, ago: "5 hr. ago",
                    topic: "Science", mood: Some("Hopeful"), title: "The ozone layer is healing",
                    body: s("In 1987 nearly every country signed the Montreal Protocol to phase out ozone-destroying chemicals. A 2023 UN-backed assessment found the ozone layer on track to recover to 1980 levels by around 2066 over Antarctica. It is proof that the world can act together on a planetary problem."),
                    source: Some("Source: Wikipedia"), up: 38, down: 2, comments: 4, vote: 0, feed: 0b10101,
                },
                Post {
                    name: "Mira", handle: "@mira", avatar: 'M', tint: 2, verified: false, ago: "3 hr. ago",
                    topic: "Nature and the planet", mood: None, title: "Walked instead of drove",
                    body: s("Took the long way to the library on foot today. Twenty minutes, three gardens I had never noticed, and a neighbor who waved me over to take some tomatoes home. Small trade, good afternoon."),
                    source: None, up: 24, down: 0, comments: 7, vote: 0, feed: 0b00111,
                },
                Post {
                    name: "Glimmer", handle: "@glimmer", avatar: '*', tint: 0, verified: true, ago: "8 hr. ago",
                    topic: "Nature and the planet", mood: Some("Hopeful"), title: "Humpback whales came back",
                    body: s("Whaling left only a few hundred humpbacks in the western South Atlantic by the 1950s. A 2019 study estimated about 25,000 there now, close to their numbers before whaling began. Protection worked."),
                    source: Some("Source: Royal Society Open Science"), up: 31, down: 1, comments: 3, vote: 0, feed: 0b10101,
                },
                Post {
                    name: "Theo", handle: "@theo", avatar: 'T', tint: 4, verified: false, ago: "1 day ago",
                    topic: "Learning", mood: None, title: "What finally made a habit stick for me",
                    body: s("I stopped trying to do the whole routine. I picked the smallest version I could not fail at, two minutes, and let it grow on its own. Three months in and it is still here."),
                    source: None, up: 17, down: 1, comments: 5, vote: 0, feed: 0b01011,
                },
            ],
            tasks: vec![
                Task { title: s("Drink some water"), done: true },
                Task { title: s("Work 25 min on one thing"), done: false },
                Task { title: s("Walk without your phone"), done: false },
                Task { title: s("Write down tomorrow's goals"), done: false },
            ],
            moments: Vec::new(),
            energy: vec![3, 4, 2, 3, 4, 5],
            energy_today: None,
            chat: vec![Message { mine: false, text: s("Hi. What is on your mind today? I can help you think something through, plan the next small step, or just listen.") }],
            coins: 80,
            active_days: 7,
            habits: vec![
                (s("Morning light, ten minutes outside"), [true, true, false, true, true, false, false]),
                (s("Read a few pages"), [true, false, true, true, false, true, false]),
                (s("Phone away at dinner"), [false, true, true, false, true, true, false]),
            ],
        }
    }

    /// Local time in the chosen zone.
    pub fn now(&self) -> Local {
        self.zone.local(self.clock)
    }

    pub fn completed(&self) -> usize {
        self.tasks.iter().filter(|t| t.done).count()
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    #[test]
    fn eastern_time_and_dst() {
        // 2026-12-01 22:21 UTC is 5:21 PM EST.
        let l = Zone::NewYork.local(Clock::from_utc(2026, 12, 1, 22, 21, 0));
        assert_eq!((l.hour, l.minute, l.weekday, l.day), (17, 21, 2, 1));
        // 2026-07-04 16:00 UTC is noon EDT.
        assert_eq!(Zone::NewYork.local(Clock::from_utc(2026, 7, 4, 16, 0, 0)).hour, 12);
        // DST 2026 starts Sunday March 8, 7:00 UTC; ends Sunday November 1, 6:00 UTC.
        assert!(!Zone::NewYork.is_dst(Clock::from_utc(2026, 3, 8, 6, 59, 59).unix));
        assert!(Zone::NewYork.is_dst(Clock::from_utc(2026, 3, 8, 7, 0, 0).unix));
        assert!(Zone::NewYork.is_dst(Clock::from_utc(2026, 11, 1, 5, 59, 59).unix));
        assert!(!Zone::NewYork.is_dst(Clock::from_utc(2026, 11, 1, 6, 0, 0).unix));
        assert!(!Zone::Phoenix.is_dst(Clock::from_utc(2026, 7, 4, 16, 0, 0).unix));
        // Year boundary in local time.
        let l = Zone::LosAngeles.local(Clock::from_utc(2027, 1, 1, 3, 0, 0));
        assert_eq!((l.year, l.month, l.day, l.hour), (2026, 12, 31, 19));
    }
}
