//! Which night a frame belongs to: noon to noon on the wall clock, named for the evening it began.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Timelike, Utc};
use chrono_tz::Tz;

/// A camera whose clock was never set writes the epoch or its firmware's birthday; amateur digital frames start later.
const FIRST_PLAUSIBLE_YEAR: i32 = 1990;

/// The computer's zone as an IANA name, `None` when the system does not say or names one the zone table lacks.
pub fn computer_time_zone() -> Option<String> {
    match iana_time_zone::get_timezone() {
        Ok(name) if name.parse::<Tz>().is_ok() => Some(name),
        Ok(name) => {
            tracing::warn!(zone = %name, "computer time zone is not a known zone");
            None
        }
        Err(e) => {
            tracing::warn!(error = %e, "computer time zone could not be read");
            None
        }
    }
}

/// An IANA zone name (`Europe/Berlin`).
pub fn parse_time_zone(name: &str) -> Result<Tz, String> {
    name.trim().parse::<Tz>().map_err(|_| format!("\"{name}\" is not a known time zone"))
}

/// The night a wall-clock time belongs to. The hour is compared as shown on the clock: twelve hours of elapsed time
/// back from local noon is 11:00 or 13:00 across a daylight-saving change.
pub fn night_of(local: NaiveDateTime) -> Option<NaiveDate> {
    if local.hour() >= 12 {
        Some(local.date())
    } else {
        local.date().pred_opt()
    }
}

/// `DATE-LOC` when present, else `DATE-OBS` in `zone`. `None` = undated.
pub fn night_for(date_loc: Option<NaiveDateTime>, date_obs: Option<DateTime<Utc>>, zone: Option<Tz>) -> Option<NaiveDate> {
    use chrono::Datelike;
    let local = match date_loc {
        Some(local) => local,
        None => date_obs?.with_timezone(&zone?).naive_local(),
    };
    if local.year() < FIRST_PLAUSIBLE_YEAR {
        return None;
    }
    night_of(local)
}

/// A `DATE-LOC` value as the wall clock it states. A zone suffix is dropped (the value is local by definition); a date
/// without a time says nothing about the night and reads as absent.
pub fn parse_date_loc(raw: &str) -> Option<NaiveDateTime> {
    let text = raw.trim();
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(local) = NaiveDateTime::parse_from_str(text, format) {
            return Some(local);
        }
    }
    DateTime::parse_from_rfc3339(text).ok().map(|dt| dt.naive_local())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }
    fn local(s: &str) -> Option<NaiveDateTime> {
        Some(parse_date_loc(s).unwrap())
    }
    fn utc(s: &str) -> Option<DateTime<Utc>> {
        Some(s.parse().unwrap())
    }
    fn zone(s: &str) -> Option<Tz> {
        Some(parse_time_zone(s).unwrap())
    }

    #[test]
    fn a_night_runs_noon_to_noon_and_is_named_for_its_evening() {
        for (time, night) in [
            ("2026-12-12T12:00:00", "2026-12-12"),
            ("2026-12-12T23:59:59.999", "2026-12-12"),
            ("2026-12-13T00:00:00", "2026-12-12"),
            ("2026-12-13T11:59:00", "2026-12-12"),
            ("2026-12-13T11:59:59.9999999", "2026-12-12"),
            ("2026-12-13T12:00:00", "2026-12-13"),
            ("2027-01-01T03:00:00", "2026-12-31"),
        ] {
            assert_eq!(night_for(local(time), None, None), Some(d(night)), "{time}");
        }
    }

    #[test]
    fn date_obs_is_read_in_the_zone_of_the_run() {
        let t = utc("2026-12-13T04:30:00Z");
        assert_eq!(night_for(None, t, zone("America/Los_Angeles")), Some(d("2026-12-12"))); // 20:30 on the 12th
        assert_eq!(night_for(None, t, zone("Europe/Berlin")), Some(d("2026-12-12"))); // 05:30 on the 13th
        assert_eq!(night_for(None, t, zone("Australia/Sydney")), Some(d("2026-12-13"))); // 15:30 on the 13th
        // DATE-LOC wins over any zone; without either a zone or DATE-LOC there is no night.
        assert_eq!(night_for(local("2026-12-12T21:30:00"), t, zone("Australia/Sydney")), Some(d("2026-12-12")));
        assert_eq!(night_for(None, t, None), None);
        assert_eq!(night_for(None, None, zone("UTC")), None);
    }

    /// Noon on the wall clock is the border on both sides of both changes, in both hemispheres.
    #[test]
    fn the_border_stays_at_wall_clock_noon_across_daylight_saving() {
        for (z, before_noon, noon, day) in [
            // Berlin, spring forward 2026-03-29 02:00: noon is 10:00Z, the day before it was 11:00Z.
            ("Europe/Berlin", "2026-03-29T09:59:00Z", "2026-03-29T10:00:00Z", "2026-03-29"),
            // Berlin, fall back 2026-10-25 03:00: noon is 11:00Z.
            ("Europe/Berlin", "2026-10-25T10:59:00Z", "2026-10-25T11:00:00Z", "2026-10-25"),
            // Sydney, spring forward 2026-10-04 02:00: noon is 01:00Z.
            ("Australia/Sydney", "2026-10-04T00:59:00Z", "2026-10-04T01:00:00Z", "2026-10-04"),
            // Sydney, fall back 2026-04-05 03:00: noon is 02:00Z.
            ("Australia/Sydney", "2026-04-05T01:59:00Z", "2026-04-05T02:00:00Z", "2026-04-05"),
        ] {
            let day = d(day);
            assert_eq!(night_for(None, utc(before_noon), zone(z)), day.pred_opt(), "{z} {before_noon}");
            assert_eq!(night_for(None, utc(noon), zone(z)), Some(day), "{z} {noon}");
        }
        // The repeated hour of the fall change belongs to one night, both times round.
        for t in ["2026-10-25T00:30:00Z", "2026-10-25T01:30:00Z"] {
            assert_eq!(night_for(None, utc(t), zone("Europe/Berlin")), Some(d("2026-10-24")));
        }
    }

    #[test]
    fn a_clock_that_was_never_set_gives_no_night() {
        assert_eq!(night_for(None, utc("1970-01-01T00:12:00Z"), zone("UTC")), None);
        assert_eq!(night_for(local("1980-01-06T22:00:00"), None, None), None);
    }

    #[test]
    fn date_loc_spellings() {
        let expected = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(22, 5, 9).unwrap();
        for s in ["2026-12-12T22:05:09", " 2026-12-12 22:05:09 ", "2026-12-12T22:05:09+01:00", "2026-12-12T22:05:09Z"] {
            assert_eq!(parse_date_loc(s), Some(expected), "{s}");
        }
        assert!(parse_date_loc("2026-12-12T22:05:09.1234567").is_some());
        for s in ["", "2026-12-12", "12/12/2026 10:05:09 PM", "n/a"] {
            assert_eq!(parse_date_loc(s), None, "{s}");
        }
    }

    #[test]
    fn unknown_zones_are_refused() {
        assert!(parse_time_zone("Europe/Atlantis").unwrap_err().contains("Europe/Atlantis"));
        assert!(parse_time_zone("").is_err());
    }
}
