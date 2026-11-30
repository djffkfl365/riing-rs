// SPDX-License-Identifier: GPL-3.0-or-later

//! Report framing and request/reply matching, independent of the OS backend.
//!
//! The hub speaks in fixed 64-byte reports. Other programs (OpenRGB, a
//! second riingctl) may have the same hidraw node open, and the kernel gives
//! every open handle a copy of every reply. So [`transact`] drains stale
//! replies first and then waits for one that the caller accepts, skipping
//! anything else (docs/design/0001, section 3).

use std::time::{Duration, Instant};

use crate::error::{Error, Header, Result};

/// Size of every report the hub sends or receives.
pub const REPORT_LEN: usize = 64;

pub type Report = [u8; REPORT_LEN];

/// Upper bound on stale reports thrown away by [`drain`]. The kernel keeps at
/// most 64 per handle, so hitting this means something keeps sending.
const MAX_DRAIN: usize = 256;

/// Build a report from a command prefix, zero-padded to [`REPORT_LEN`].
///
/// # Panics
/// If `bytes` is longer than [`REPORT_LEN`]; that is a programming error.
pub fn report(bytes: &[u8]) -> Report {
    assert!(bytes.len() <= REPORT_LEN, "report payload too long");
    let mut r = [0u8; REPORT_LEN];
    r[..bytes.len()].copy_from_slice(bytes);
    r
}

/// A channel that moves whole reports to and from one hub.
pub trait Transport {
    fn write_report(&mut self, report: &Report) -> Result<()>;

    /// Wait up to `timeout` for one report. `Ok(None)` means nothing arrived.
    fn read_report(&mut self, timeout: Duration) -> Result<Option<Report>>;
}

/// Throw away every report already queued. Returns how many were dropped.
///
/// Stops after `MAX_DRAIN` (256) reports even if more keep coming (some other
/// program is talking to the hub non-stop). That is harmless: [`transact`]
/// skips foreign replies anyway, draining only saves it work.
pub fn drain<T: Transport + ?Sized>(t: &mut T) -> Result<usize> {
    let mut dropped = 0;
    while dropped < MAX_DRAIN && t.read_report(Duration::ZERO)?.is_some() {
        dropped += 1;
    }
    Ok(dropped)
}

/// Send `request` and return the first reply for which `accept` is true.
///
/// Replies that `accept` rejects are skipped: they belong to some other
/// program using the same hub. Fails with [`Error::Timeout`] if no accepted
/// reply arrives within `timeout`. Retrying is up to the caller.
///
/// Reports that are already queued when the deadline passes are still
/// checked, so a burst of foreign replies cannot hide ours.
pub fn transact<T, F>(
    t: &mut T,
    request: &Report,
    timeout: Duration,
    mut accept: F,
) -> Result<Report>
where
    T: Transport + ?Sized,
    F: FnMut(&Report) -> bool,
{
    drain(t)?;
    t.write_report(request)?;

    // A deadline too far away to represent just means "wait forever".
    let deadline = Instant::now().checked_add(timeout);
    let mut late = 0;
    loop {
        let remaining = match deadline {
            Some(d) => d.saturating_duration_since(Instant::now()),
            None => timeout,
        };
        if remaining.is_zero() {
            // Past the deadline: only look at what is already queued.
            late += 1;
            if late > MAX_DRAIN {
                return Err(Error::Timeout {
                    request: Header::of(request),
                });
            }
        }
        match t.read_report(remaining)? {
            Some(reply) if accept(&reply) => return Ok(reply),
            Some(_) => continue,
            None => {
                return Err(Error::Timeout {
                    request: Header::of(request),
                });
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod mock {
    use super::*;
    use std::collections::VecDeque;

    /// Scripted transport: each write releases the next batch of replies.
    #[derive(Default)]
    pub struct MockTransport {
        /// Replies waiting to be read (what the kernel would have queued).
        pub queued: VecDeque<Report>,
        /// One batch per write, appended to `queued` when that write happens.
        pub on_write: VecDeque<Vec<Report>>,
        pub written: Vec<Report>,
        /// Timeout passed to each `read_report` call. The mock never waits.
        pub read_timeouts: Vec<Duration>,
    }

    impl Transport for MockTransport {
        fn write_report(&mut self, report: &Report) -> Result<()> {
            self.written.push(*report);
            if let Some(batch) = self.on_write.pop_front() {
                self.queued.extend(batch);
            }
            Ok(())
        }

        fn read_report(&mut self, timeout: Duration) -> Result<Option<Report>> {
            self.read_timeouts.push(timeout);
            Ok(self.queued.pop_front())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::MockTransport;
    use super::*;

    const T: Duration = Duration::from_millis(50);

    fn header_is(prefix: &'static [u8]) -> impl Fn(&Report) -> bool {
        move |r| r.starts_with(prefix)
    }

    #[test]
    fn report_pads_with_zeros() {
        let r = report(&[0x33, 0x51, 0x01]);
        assert_eq!(&r[..3], &[0x33, 0x51, 0x01]);
        assert!(r[3..].iter().all(|&b| b == 0));
    }

    #[test]
    #[should_panic]
    fn report_rejects_oversized_payload() {
        report(&[0; REPORT_LEN + 1]);
    }

    #[test]
    fn returns_matching_reply() {
        let mut t = MockTransport::default();
        t.on_write
            .push_back(vec![report(&[0x33, 0x51, 0x01, 0xff, 0x3c])]);

        let got = transact(
            &mut t,
            &report(&[0x33, 0x51, 0x01]),
            T,
            header_is(&[0x33, 0x51, 0x01]),
        )
        .unwrap();

        assert_eq!(got[4], 0x3c);
        assert_eq!(t.written.len(), 1);
    }

    #[test]
    fn skips_foreign_replies() {
        // OpenRGB's lighting reply arrives before ours.
        let mut t = MockTransport::default();
        t.on_write.push_back(vec![
            report(&[0x32, 0x52, 0x01]),
            report(&[0x33, 0x51, 0x02, 0xff, 0x3c]),
        ]);

        let got = transact(
            &mut t,
            &report(&[0x33, 0x51, 0x02]),
            T,
            header_is(&[0x33, 0x51, 0x02]),
        )
        .unwrap();

        assert_eq!(&got[..3], &[0x33, 0x51, 0x02]);
    }

    #[test]
    fn stale_replies_are_drained_before_writing() {
        // A matching-looking reply left over from earlier must not be returned.
        let mut t = MockTransport::default();
        t.queued.push_back(report(&[0x33, 0x51, 0x01, 0xff, 0x00]));
        t.on_write
            .push_back(vec![report(&[0x33, 0x51, 0x01, 0xff, 0x3c])]);

        let got = transact(
            &mut t,
            &report(&[0x33, 0x51, 0x01]),
            T,
            header_is(&[0x33, 0x51, 0x01]),
        )
        .unwrap();

        assert_eq!(got[4], 0x3c);
    }

    #[test]
    fn times_out_without_matching_reply() {
        let mut t = MockTransport::default();
        t.on_write.push_back(vec![report(&[0x32, 0x52, 0x01])]);

        let err = transact(
            &mut t,
            &report(&[0x33, 0x51, 0x01]),
            T,
            header_is(&[0x33, 0x51, 0x01]),
        )
        .unwrap_err();

        assert!(matches!(err, Error::Timeout { .. }));
        assert_eq!(err.to_string(), "no reply to 33 51 01 from the hub");
    }

    #[test]
    fn zero_timeout_still_checks_queued_replies() {
        // The deadline is already over when we start reading, but our reply
        // is queued behind a foreign one: it must still be found.
        let mut t = MockTransport::default();
        t.on_write.push_back(vec![
            report(&[0x32, 0x52, 0x01]),
            report(&[0x33, 0x51, 0x01, 0xff, 0x3c]),
        ]);

        let got = transact(
            &mut t,
            &report(&[0x33, 0x51, 0x01]),
            Duration::ZERO,
            header_is(&[0x33, 0x51, 0x01]),
        )
        .unwrap();

        assert_eq!(got[4], 0x3c);
        assert!(t.read_timeouts.iter().all(|d| d.is_zero()));
    }

    #[test]
    fn huge_timeout_does_not_overflow() {
        let mut t = MockTransport::default();
        t.on_write
            .push_back(vec![report(&[0x33, 0x51, 0x01, 0xff, 0x3c])]);

        transact(
            &mut t,
            &report(&[0x33, 0x51, 0x01]),
            Duration::MAX,
            header_is(&[0x33, 0x51, 0x01]),
        )
        .unwrap();
    }

    #[test]
    fn drain_stops_at_cap() {
        let mut t = MockTransport::default();
        t.queued
            .extend(std::iter::repeat_n(report(&[0x32, 0x52]), MAX_DRAIN + 10));
        assert_eq!(drain(&mut t).unwrap(), MAX_DRAIN);
        assert_eq!(t.queued.len(), 10);
    }
}
