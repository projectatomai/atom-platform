//! Shared session state: the journal, the clock, this machine and identity.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Wall-clock time as the kernel read it from the real-time clock.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// 0 = Sunday.
    pub weekday: u8,
    /// 1..=12
    pub month: u8,
    pub day: u8,
}

impl Clock {
    pub fn advance_ms(&mut self, ms: &mut u32) -> bool {
        let mut changed = false;
        while *ms >= 1000 {
            *ms -= 1000;
            self.second += 1;
            if self.second == 60 {
                self.second = 0;
                self.minute += 1;
                changed = true;
                if self.minute == 60 {
                    self.minute = 0;
                    self.hour = (self.hour + 1) % 24;
                }
            }
        }
        changed
    }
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
    pub clock: Clock,
    pub machine: Machine,
    /// Display name once signed in with a Glimmer ID passkey.
    pub glimmer_id: Option<String>,
    pub unlocked: bool,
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
            machine,
            glimmer_id: None,
            unlocked: false,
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

    pub fn completed(&self) -> usize {
        self.tasks.iter().filter(|t| t.done).count()
    }
}
