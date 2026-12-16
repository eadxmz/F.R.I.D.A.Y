use chrono::{Datelike, Local, NaiveDate, Timelike};
use std::f64::consts::PI;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrayerName {
    Fajr,
    Sunrise,
    Dhuhr,
    Sunset,
    Maghrib,
    Isha,
    Midnight,
}

impl PrayerName {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fajr => "Fajr",
            Self::Sunrise => "Sunrise",
            Self::Dhuhr => "Dhuhr",
            Self::Sunset => "Sunset",
            Self::Maghrib => "Maghrib",
            Self::Isha => "Isha",
            Self::Midnight => "Midnight",
        }
    }

    #[allow(dead_code)]
    pub fn is_obligatory_pause(self) -> bool {
        matches!(self, Self::Fajr | Self::Dhuhr | Self::Maghrib | Self::Isha)
    }

    pub fn is_afternoon_lunch(self) -> bool {
        matches!(self, Self::Dhuhr)
    }
}

#[derive(Debug, Clone)]
pub struct LocationConfig {
    pub city: String,
    pub lat: f64,
    pub lon: f64,
    pub tz_offset_hours: f64,
}

impl Default for LocationConfig {
    fn default() -> Self {
        // Default to Delhi (IST +5.5) if user hasn't set their city yet
        Self {
            city: "Delhi".into(),
            lat: 28.6139,
            lon: 77.2090,
            tz_offset_hours: 5.5,
        }
    }
}

#[derive(Debug, Clone)]
pub struct JafariPrayerTimes {
    #[allow(dead_code)]
    pub date: NaiveDate,
    pub city: String,
    pub fajr_min: u32,
    pub sunrise_min: u32,
    pub dhuhr_min: u32,
    pub sunset_min: u32,
    pub maghrib_min: u32,
    pub isha_min: u32,
    pub midnight_min: u32,
}

impl JafariPrayerTimes {
    pub fn obligatory_slots(&self) -> [(PrayerName, u32); 4] {
        [
            (PrayerName::Fajr, self.fajr_min),
            (PrayerName::Dhuhr, self.dhuhr_min),
            (PrayerName::Maghrib, self.maghrib_min),
            (PrayerName::Isha, self.isha_min),
        ]
    }

    pub fn next_prayer_from(&self, now_min: u32) -> (PrayerName, i32) {
        for (p, m) in self.obligatory_slots() {
            if m >= now_min {
                return (p, (m - now_min) as i32);
            }
        }
        // Wrap to tomorrow's Fajr estimate
        let mins_left = (1440 - now_min as i32) + self.fajr_min as i32;
        (PrayerName::Fajr, mins_left)
    }

    pub fn format_summary_lines(&self) -> Vec<String> {
        vec![
            format!("Location: {} (Shia Ithna Ashari / Leva Qum Jafari)", self.city),
            format!("Fajr (16 deg):     {}", fmt_min_12h(self.fajr_min)),
            format!("Sunrise:           {}", fmt_min_12h(self.sunrise_min)),
            format!("Dhuhr (Noon+1m):   {}", fmt_min_12h(self.dhuhr_min)),
            format!("Sunset:            {}", fmt_min_12h(self.sunset_min)),
            format!("Maghrib (4 deg):   {}", fmt_min_12h(self.maghrib_min)),
            format!("Isha (14 deg):     {}", fmt_min_12h(self.isha_min)),
            format!("Midnight (Jafari): {}", fmt_min_12h(self.midnight_min)),
        ]
    }
}

pub fn fmt_min_12h(total_min: u32) -> String {
    let m_mod = total_min % 1440;
    let h24 = m_mod / 60;
    let min = m_mod % 60;
    let ampm = if h24 < 12 { "AM" } else { "PM" };
    let h12 = match h24 % 12 {
        0 => 12,
        h => h,
    };
    format!("{:02}:{:02} {}", h12, min, ampm)
}

/// Computes astronomical prayer times for Shia Ithna Ashari (Leva Institute, Qum / Jafari):
/// - Fajr: 16 deg below horizon
/// - Maghrib: 4 deg below horizon
/// - Isha: 14 deg below horizon
/// - Midnight: halfway between Sunset and Fajr
pub fn compute_jafari_times(date: NaiveDate, loc: &LocationConfig) -> JafariPrayerTimes {
    let jd = julian_day(date.year(), date.month() as i32, date.day() as i32);
    let d = jd - 2451545.0;

    let deg2rad = PI / 180.0;
    let rad2deg = 180.0 / PI;

    let g = (357.529 + 0.98560028 * d).rem_euclid(360.0);
    let q = (280.459 + 0.98564736 * d).rem_euclid(360.0);
    let l_ecl = (q + 1.915 * (g * deg2rad).sin() + 0.020 * (2.0 * g * deg2rad).sin()).rem_euclid(360.0);

    let eps = 23.439 - 0.00000036 * d;
    let sin_decl = (eps * deg2rad).sin() * (l_ecl * deg2rad).sin();
    let decl = sin_decl.asin(); // radians

    let ra_rad = ((eps * deg2rad).cos() * (l_ecl * deg2rad).sin()).atan2((l_ecl * deg2rad).cos());
    let mut ra_hours = ra_rad * rad2deg / 15.0;
    ra_hours = ra_hours.rem_euclid(24.0);

    let mut eot = q / 15.0 - ra_hours;
    if eot > 12.0 {
        eot -= 24.0;
    } else if eot < -12.0 {
        eot += 24.0;
    }

    let noon_h = 12.0 + loc.tz_offset_hours - (loc.lon / 15.0) - eot;
    let lat_r = loc.lat * deg2rad;

    let hour_angle_hours = |depression_deg: f64| -> f64 {
        let num = -((depression_deg * deg2rad).sin()) - lat_r.sin() * decl.sin();
        let den = (lat_r.cos() * decl.cos()).max(1e-9);
        let cos_h = (num / den).clamp(-1.0, 1.0);
        cos_h.acos() * rad2deg / 15.0
    };

    let fajr_h = noon_h - hour_angle_hours(16.0);
    let sunrise_h = noon_h - hour_angle_hours(0.833);
    let dhuhr_h = noon_h + (1.0 / 60.0); // 1 min Dhuhr safety margin
    let sunset_h = noon_h + hour_angle_hours(0.833);
    let maghrib_h = noon_h + hour_angle_hours(4.0); // Shia Ithna Ashari 4 deg standard
    let isha_h = noon_h + hour_angle_hours(14.0); // Shia Ithna Ashari 14 deg standard

    let mut fajr_next = fajr_h;
    if fajr_next < sunset_h {
        fajr_next += 24.0;
    }
    let midnight_h = (sunset_h + 0.5 * (fajr_next - sunset_h)).rem_euclid(24.0);

    let to_min = |h: f64| -> u32 {
        let m = (h.rem_euclid(24.0) * 60.0).round() as i32;
        m.rem_euclid(1440) as u32
    };

    JafariPrayerTimes {
        date,
        city: loc.city.clone(),
        fajr_min: to_min(fajr_h),
        sunrise_min: to_min(sunrise_h),
        dhuhr_min: to_min(dhuhr_h),
        sunset_min: to_min(sunset_h),
        maghrib_min: to_min(maghrib_h),
        isha_min: to_min(isha_h),
        midnight_min: to_min(midnight_h),
    }
}

impl PrayerName {
    /// Post-Azan active grace window in minutes during which turning on Study Mode
    /// still recognizes an ongoing Namaz (Dhuhr includes lunch break: 75m; others: 40m).
    pub fn grace_window_mins(self) -> u32 {
        match self {
            PrayerName::Dhuhr => 75,
            PrayerName::Fajr | PrayerName::Maghrib | PrayerName::Isha => 40,
            _ => 0,
        }
    }
}

impl JafariPrayerTimes {
    /// Checks whether `now_min` falls inside the active post-Azan window of the most
    /// recent obligatory prayer (`0..=75m` past Dhuhr, `0..=40m` past Fajr/Maghrib/Isha).
    pub fn active_grace_prayer(&self, now_min: u32) -> Option<(PrayerName, u32)> {
        let candidates = [
            (PrayerName::Isha, self.isha_min),
            (PrayerName::Maghrib, self.maghrib_min),
            (PrayerName::Dhuhr, self.dhuhr_min),
            (PrayerName::Fajr, self.fajr_min),
        ];
        for (prayer, start) in candidates {
            if now_min >= start {
                let elapsed = now_min - start;
                if elapsed <= prayer.grace_window_mins() {
                    return Some((prayer, elapsed));
                }
                return None;
            }
        }
        None
    }
}

pub fn today_jafari_times(loc: &LocationConfig) -> (JafariPrayerTimes, u32) {
    let now = Local::now();
    let date = now.date_naive();
    let now_min = now.hour() * 60 + now.minute();
    (compute_jafari_times(date, loc), now_min)
}

fn julian_day(year: i32, month: i32, day: i32) -> f64 {
    let (y, m) = if month <= 2 {
        (year - 1, month + 12)
    } else {
        (year, month)
    };
    let a = (y as f64 / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    (365.25 * (y as f64 + 4716.0)).floor()
        + (30.6001 * (m as f64 + 1.0)).floor()
        + day as f64
        + b
        - 1524.5
}

pub fn lookup_offline_city(raw_city: &str) -> Option<LocationConfig> {
    let q = raw_city.trim().to_lowercase();
    let cities: [(&str, f64, f64, f64); 36] = [
        ("mumbai", 19.0760, 72.8777, 5.5),
        ("delhi", 28.6139, 77.2090, 5.5),
        ("new delhi", 28.6139, 77.2090, 5.5),
        ("hyderabad", 17.3850, 78.4867, 5.5),
        ("lucknow", 26.8467, 80.9462, 5.5),
        ("kolkata", 22.5726, 88.3639, 5.5),
        ("bengaluru", 12.9716, 77.5946, 5.5),
        ("bangalore", 12.9716, 77.5946, 5.5),
        ("chennai", 13.0827, 80.2707, 5.5),
        ("pune", 18.5204, 73.8567, 5.5),
        ("ahmedabad", 23.0225, 72.5714, 5.5),
        ("jaipur", 26.9124, 75.7873, 5.5),
        ("patna", 25.5941, 85.1376, 5.5),
        ("srinagar", 34.0837, 74.7973, 5.5),
        ("aligarh", 27.8974, 78.0880, 5.5),
        ("bhopal", 23.2599, 77.4126, 5.5),
        ("indore", 22.7196, 75.8577, 5.5),
        ("surat", 21.1702, 72.8311, 5.5),
        ("nagpur", 21.1458, 79.0882, 5.5),
        ("chandigarh", 30.7333, 76.7794, 5.5),
        ("varanasi", 25.3176, 82.9739, 5.5),
        ("kanpur", 26.4499, 80.3319, 5.5),
        ("agra", 27.1767, 78.0081, 5.5),
        ("kargil", 34.5539, 76.1349, 5.5),
        ("leh", 34.1526, 77.5771, 5.5),
        ("karachi", 24.8607, 67.0011, 5.0),
        ("lahore", 31.5204, 74.3587, 5.0),
        ("qum", 34.6416, 50.8746, 3.5),
        ("qom", 34.6416, 50.8746, 3.5),
        ("tehran", 35.6892, 51.3890, 3.5),
        ("najaf", 32.0000, 44.3360, 3.0),
        ("karbala", 32.6160, 44.0249, 3.0),
        ("dubai", 25.2048, 55.2708, 4.0),
        ("london", 51.5074, -0.1278, 0.0),
        ("new york", 40.7128, -74.0060, -5.0),
        ("toronto", 43.6532, -79.3832, -5.0),
    ];

    for &(name, lat, lon, tz) in &cities {
        if q == name || name.contains(&q) || q.contains(name) {
            return Some(LocationConfig {
                city: title_city(name),
                lat,
                lon,
                tz_offset_hours: tz,
            });
        }
    }
    None
}

fn title_city(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(c) => format!("{}{}", c.to_uppercase(), cs.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shia_jafari_prayer_times_qum_and_india() {
        let lucknow = lookup_offline_city("Lucknow").unwrap();
        assert!((lucknow.tz_offset_hours - 5.5).abs() < 1e-6);

        let d = NaiveDate::from_ymd_opt(2026, 6, 21).unwrap();
        let pt = compute_jafari_times(d, &lucknow);
        // Logical chronological ordering on summer solstice:
        assert!(pt.fajr_min < pt.sunrise_min);
        assert!(pt.sunrise_min < pt.dhuhr_min);
        assert!(pt.dhuhr_min < pt.sunset_min);
        // Maghrib (4 deg below horizon) MUST occur distinctly AFTER Sunset (0.833 deg):
        assert!(
            pt.maghrib_min >= pt.sunset_min + 14 && pt.maghrib_min <= pt.sunset_min + 35,
            "Sunset={}, Maghrib={}",
            pt.sunset_min,
            pt.maghrib_min
        );
        // Isha (14 deg) after Maghrib (4 deg)
        assert!(pt.isha_min > pt.maghrib_min + 25);
        assert!(PrayerName::Dhuhr.is_afternoon_lunch());
        assert!(!PrayerName::Maghrib.is_afternoon_lunch());

        // Active grace window checks (Dhuhr: 0..=75m, Maghrib/Fajr/Isha: 0..=40m)
        assert_eq!(pt.active_grace_prayer(pt.dhuhr_min + 18), Some((PrayerName::Dhuhr, 18)));
        assert_eq!(pt.active_grace_prayer(pt.dhuhr_min + 75), Some((PrayerName::Dhuhr, 75)));
        assert_eq!(pt.active_grace_prayer(pt.dhuhr_min + 76), None);
        assert_eq!(pt.active_grace_prayer(pt.maghrib_min + 12), Some((PrayerName::Maghrib, 12)));
        assert_eq!(pt.active_grace_prayer(pt.maghrib_min + 41), None);
        assert_eq!(pt.active_grace_prayer(pt.fajr_min + 5), Some((PrayerName::Fajr, 5)));
    }
}
