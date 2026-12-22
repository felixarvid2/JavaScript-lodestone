//! Native host services for the pinned QuickJS runtime.
//!
//! QuickJS delegates its current time, `Math.random` seed, and local time-zone
//! lookup to the host. The default provider preserves those native algorithms;
//! alternate embedders implement the public typed boundary instead.

use std::cell::RefCell;
use std::env;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oxide_core::host::{Host as CoreHost, Monotonic, Stream};
#[cfg(feature = "api")]
use quickjs_oxide::engine::api::core::Host;
use tz::TimeZone;

/// Native host services implementing `oxide_core::host::Host` directly,
/// without pulling in the embedding API or compiler front end.
#[derive(Debug, Default)]
pub struct CoreSystemHost {
    cached_time_zone: RefCell<Option<CachedTimeZone>>,
}

/// How long a zone is used before the process's `TZ` and `/etc/localtime` are looked at again.
const ZONE_LIFETIME: Duration = Duration::from_millis(500);

/// The start of 1973. Since then every zone has changed its offset at a whole minute, for the last
/// change at another second was the one of Liberia in 1972.
const WHOLE_MINUTES: i64 = 94_694_400;

/// Offsets kept for the minutes asked about last.
const KEPT_OFFSETS: usize = 64;

/// The core's host over the system clock and the host TZif/POSIX
/// rules; output and files are the process's.
#[cfg(feature = "api")]
#[derive(Debug, Default)]
pub struct SystemHost(CoreSystemHost);

#[derive(Debug)]
struct CachedTimeZone {
    environment: Option<OsString>,
    time_zone: TimeZone,
    read_at: Instant,
    /// The minutes asked about, each at its last bits, and their offsets.
    offsets: [(i64, i32); KEPT_OFFSETS],
}

impl CachedTimeZone {
    fn read(environment: Option<OsString>) -> CachedTimeZone {
        // QuickJS's Windows path also falls back to zero when the host
        // conversion fails. The POSIX path assumes localtime_r works.
        let time_zone =
            load_host_time_zone(environment.as_deref()).unwrap_or_else(|_| TimeZone::utc());
        CachedTimeZone {
            environment,
            time_zone,
            read_at: Instant::now(),
            offsets: [(i64::MIN, 0); KEPT_OFFSETS],
        }
    }

    fn offset(&mut self, unix_seconds: i64) -> i32 {
        if unix_seconds < WHOLE_MINUTES {
            return timezone_offset_at(&self.time_zone, unix_seconds);
        }
        let minute = unix_seconds.div_euclid(60);
        let kept = &mut self.offsets[minute.rem_euclid(KEPT_OFFSETS as i64) as usize];
        if kept.0 != minute {
            *kept = (minute, timezone_offset_at(&self.time_zone, unix_seconds));
        }
        kept.1
    }
}

impl CoreSystemHost {
    fn timezone_offset_minutes(&self, epoch_millis: i64) -> i32 {
        let unix_seconds = epoch_millis / 1_000;
        let mut cached = self.cached_time_zone.borrow_mut();
        // libc's localtime path consults the host's current configuration, so a change stays
        // observable, but not at the price of reading `/etc/localtime` for every field of a date.
        if let Some(zone) = &mut *cached {
            if zone.read_at.elapsed() < ZONE_LIFETIME {
                return zone.offset(unix_seconds);
            }
            let environment = env::var_os("TZ");
            if environment.is_some() && environment == zone.environment {
                zone.read_at = Instant::now();
                return zone.offset(unix_seconds);
            }
        }
        cached
            .insert(CachedTimeZone::read(env::var_os("TZ")))
            .offset(unix_seconds)
    }
}

fn collection_now_ns() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_nanos() as u64
}

impl CoreHost for CoreSystemHost {
    fn write(&mut self, stream: Stream, text: &[u8]) {
        match stream {
            Stream::Stdout => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(text);
                let _ = out.flush();
            }
            Stream::Stderr => {
                let mut out = std::io::stderr().lock();
                let _ = out.write_all(text);
                let _ = out.flush();
            }
        }
    }

    fn now_ms(&mut self) -> f64 {
        system_time_millis(SystemTime::now()) as f64
    }

    fn local_tz_offset_minutes(&mut self, utc_ms: f64) -> i32 {
        if utc_ms.is_finite() {
            self.timezone_offset_minutes(utc_ms as i64)
        } else {
            0
        }
    }

    fn random_seed(&mut self) -> u64 {
        system_time_random_seed(SystemTime::now())
    }

    fn read_file(&mut self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn monotonic(&mut self) -> Monotonic {
        Monotonic::new(collection_now_ns)
    }

    fn performance_now_ms(&mut self) -> f64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
    }

    fn sleep_ms(&mut self, milliseconds: f64) {
        if milliseconds > 0.0
            && let Ok(duration) = Duration::try_from_secs_f64(milliseconds / 1000.0)
        {
            std::thread::sleep(duration);
        }
    }
}

#[cfg(feature = "api")]
impl Host for SystemHost {
    fn now_ms(&mut self) -> f64 {
        self.0.now_ms()
    }

    fn local_tz_offset_minutes(&mut self, utc_ms: f64) -> i32 {
        self.0.local_tz_offset_minutes(utc_ms)
    }

    fn random_seed(&mut self) -> u64 {
        self.0.random_seed()
    }
}

fn timezone_offset_at(time_zone: &TimeZone, unix_seconds: i64) -> i32 {
    time_zone
        .find_local_time_type(unix_seconds)
        .ok()
        .map_or(0, |local| -local.ut_offset() / 60)
}

fn load_host_time_zone(environment: Option<&OsStr>) -> Result<TimeZone, tz::Error> {
    match environment {
        Some(value) if value.is_empty() => Ok(TimeZone::utc()),
        Some(value) => value
            .to_str()
            .map_or_else(TimeZone::local, TimeZone::from_posix_tz),
        None => TimeZone::local(),
    }
}

fn system_time_millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration_millis_saturating(duration),
        Err(error) => {
            let duration = error.duration();
            let whole = duration_millis_saturating(duration);
            let fractional = i64::from(duration.subsec_nanos() % 1_000_000 != 0);
            whole.saturating_add(fractional).saturating_neg()
        }
    }
}

fn duration_millis_saturating(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn system_time_random_seed(time: SystemTime) -> u64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_micros() as u64,
        Err(error) => 0_u64.wrapping_sub(error.duration().as_micros() as u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kept offsets against the zone's own, around both changes of a year and over minutes
    /// that share a place.
    #[test]
    fn kept_offsets_are_the_zones() {
        for rule in [
            "CET-1CEST,M3.5.0,M10.5.0/3",
            "IST-5:30",
            "NST3:30NDT,M3.2.0,M11.1.0",
        ] {
            let mut zone = CachedTimeZone::read(Some(rule.into()));
            for near in [
                0,
                WHOLE_MINUTES,
                1_774_746_000,
                1_792_890_000,
                1_772_951_400,
            ] {
                for step in -400..400 {
                    for second in [near + step * 17, near + step * 60 * 64] {
                        let expected = timezone_offset_at(&zone.time_zone, second);
                        assert_eq!(zone.offset(second), expected, "{rule} {second}");
                        assert_eq!(zone.offset(second), expected, "{rule} {second}");
                    }
                }
            }
        }
    }

    #[test]
    fn pre_epoch_submillisecond_time_rounds_like_gettimeofday() {
        assert_eq!(system_time_millis(UNIX_EPOCH), 0);
        assert_eq!(
            system_time_millis(UNIX_EPOCH.checked_sub(Duration::from_nanos(1)).unwrap()),
            -1
        );
        assert_eq!(
            system_time_millis(
                UNIX_EPOCH
                    .checked_sub(Duration::from_micros(999_999))
                    .unwrap()
            ),
            -1_000
        );
        assert_eq!(
            system_time_millis(UNIX_EPOCH.checked_sub(Duration::from_secs(1)).unwrap()),
            -1_000
        );
        assert_eq!(
            system_time_millis(UNIX_EPOCH.checked_add(Duration::from_micros(999)).unwrap()),
            0
        );
    }

    #[test]
    fn system_random_seed_preserves_quickjs_microsecond_shape() {
        assert_eq!(system_time_random_seed(UNIX_EPOCH), 0);
        assert_eq!(
            system_time_random_seed(UNIX_EPOCH.checked_add(Duration::from_micros(7)).unwrap()),
            7
        );
        assert_eq!(
            system_time_random_seed(UNIX_EPOCH.checked_sub(Duration::from_micros(7)).unwrap()),
            0_u64.wrapping_sub(7)
        );
    }

    #[test]
    fn explicit_timezone_loading_covers_empty_and_posix_forms() {
        let offset = |time_zone: &TimeZone, unix_seconds| {
            -time_zone
                .find_local_time_type(unix_seconds)
                .unwrap()
                .ut_offset()
                / 60
        };
        assert_eq!(
            offset(&load_host_time_zone(Some(OsStr::new(""))).unwrap(), 0),
            0
        );
        assert_eq!(
            offset(&load_host_time_zone(Some(OsStr::new("UTC0"))).unwrap(), 0),
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn tz_rules_use_quickjs_offset_sign_and_historical_instants() {
        let shanghai = TimeZone::from_posix_tz("Asia/Shanghai").unwrap();
        let new_york = TimeZone::from_posix_tz("America/New_York").unwrap();

        let js_offset = |time_zone: &TimeZone, unix_seconds| {
            -time_zone
                .find_local_time_type(unix_seconds)
                .unwrap()
                .ut_offset()
                / 60
        };

        assert_eq!(js_offset(&shanghai, 0), -480);
        assert_eq!(js_offset(&new_york, 1_609_459_200), 300);
        assert_eq!(js_offset(&new_york, 1_625_097_600), 240);
    }

    #[cfg(unix)]
    #[test]
    fn explicit_iana_timezone_uses_the_system_zoneinfo_database() {
        let shanghai = load_host_time_zone(Some(OsStr::new("Asia/Shanghai"))).unwrap();
        let offset = -shanghai.find_local_time_type(0).unwrap().ut_offset() / 60;
        assert_eq!(offset, -480);
    }

    #[test]
    fn millisecond_to_second_conversion_truncates_toward_zero() {
        assert_eq!(-999_i64 / 1_000, 0);
        assert_eq!(-1_001_i64 / 1_000, -1);
        assert_eq!(999_i64 / 1_000, 0);
        assert_eq!(1_001_i64 / 1_000, 1);
    }
}
