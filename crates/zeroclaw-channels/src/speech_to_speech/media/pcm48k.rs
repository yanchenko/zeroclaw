//! Fixed-rate PCM bridge between a 48 kHz, 10 ms mono transport (such as
//! tgcalls) and one already-admitted provider media endpoint. No transport
//! authentication, native dependency or second call owner.

use super::MediaEndpoint;
use std::{sync::Arc, time::Instant};

// Q15 Blackman-windowed sinc at 48 kHz, cutoffs 6.8 kHz / 10.4 kHz.
// 97/65 taps, respectively; integer sums 32768 (unit DC) and 65536
// (gain two for zero-insertion interpolation). Not a device latency claim.
const DOWN: [i16; 97] = [
    0, 0, 0, 1, 1, 1, -1, -5, -6, -1, 8, 15, 11, -6, -27, -31, -9, 32, 60, 44, -17, -86, -102, -33,
    87, 169, 129, -34, -217, -265, -99, 198, 408, 328, -55, -497, -639, -274, 437, 992, 865, -72,
    -1320, -1928, -1031, 1554, 5065, 8092, 9284, 8092, 5065, 1554, -1031, -1928, -1320, -72, 865,
    992, 437, -274, -639, -497, -55, 328, 408, 198, -99, -265, -217, -34, 129, 169, 87, -33, -102,
    -86, -17, 44, 60, 32, -9, -31, -27, -6, 11, 15, 8, -1, -6, -5, -1, 1, 1, 1, 0, 0, 0,
];
const UP: [i16; 65] = [
    0, -1, 0, 6, 4, -15, -21, 20, 55, -8, -105, -43, 155, 153, -169, -328, 92, 543, 137, -731,
    -567, 776, 1205, -517, -2006, -256, 2865, 1889, -3637, -5429, 4176, 20324, 28402, 20324, 4176,
    -5429, -3637, 1889, 2865, -256, -2006, -517, 1205, 776, -567, -731, 137, 543, 92, -328, -169,
    153, 155, -43, -105, -8, 55, 20, -21, -15, 4, 6, 0, -1, 0,
];

struct Fir<const N: usize> {
    samples: [i16; N],
    next: usize,
}

impl<const N: usize> Default for Fir<N> {
    fn default() -> Self {
        Self {
            samples: [0; N],
            next: 0,
        }
    }
}

impl<const N: usize> Fir<N> {
    fn push(&mut self, sample: i16) {
        self.samples[self.next] = sample;
        self.next = (self.next + 1) % N;
    }

    fn get(&self, coefficients: &[i16; N]) -> i16 {
        let mut i = self.next;
        let mut sum = 0i64;
        for coefficient in coefficients {
            i = if i == 0 { N - 1 } else { i - 1 };
            sum += i64::from(self.samples[i]) * i64::from(*coefficient);
        }
        let rounded = (sum + if sum >= 0 { 16_384 } else { -16_384 }) / 32_768;
        rounded.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum CaptureDisposition {
    Buffered,
    Submitted,
    Dropped,
    Closed,
}

/// One frame considered for a native push. Recheck with the originating
/// bridge immediately before handing it to the transport; already handed
/// native frames cannot be recalled.
pub struct Playback48k {
    samples: [i16; 480],
    epoch: Option<u64>,
    tick: u64,
    origin: Arc<()>,
    revision: u64,
}

impl Playback48k {
    pub fn epoch(&self) -> Option<u64> {
        self.epoch
    }
}

/// Transfer exactly one admitted endpoint into the transport's sole owner.
/// The tick is the owner's monotonic 10 ms slot, not a provider sequence.
/// Missing slots reset filter and partial-frame state; duplicate/old slots
/// never produce catch-up frames. Native queue age/loss is not derivable
/// from this tick; the native adapter must independently enforce its limits.
pub struct Pcm48kBridge {
    endpoint: MediaEndpoint,
    down: Fir<97>,
    pending_capture: Option<(Instant, [i16; 160])>,
    last_capture: Option<u64>,
    up: Fir<65>,
    pending_playback: Option<[i16; 480]>,
    last_playback: Option<u64>,
    rendered_epoch: Option<u64>,
    origin: Arc<()>,
    render_revision: u64,
}

impl Pcm48kBridge {
    pub fn new(endpoint: MediaEndpoint) -> Self {
        Self {
            endpoint,
            down: Fir::default(),
            pending_capture: None,
            last_capture: None,
            up: Fir::default(),
            pending_playback: None,
            last_playback: None,
            rendered_epoch: None,
            origin: Arc::new(()),
            render_revision: 0,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.endpoint.is_closed()
    }

    pub fn close(&self) {
        self.endpoint.close();
    }

    fn reset_capture(&mut self) {
        self.down = Fir::default();
        self.pending_capture = None;
    }

    fn reset_playback(&mut self) {
        self.up = Fir::default();
        self.pending_playback = None;
        self.rendered_epoch = None;
        self.render_revision = self.render_revision.wrapping_add(1);
    }

    fn frame(&self, tick: u64, epoch: Option<u64>, samples: [i16; 480]) -> Playback48k {
        Playback48k {
            samples,
            epoch,
            tick,
            origin: self.origin.clone(),
            revision: self.render_revision,
        }
    }

    /// Explicit local discontinuity (e.g. known native queue gap). Last
    /// consumed tick remains monotonic, so reset cannot authorize a replay.
    pub fn reset(&mut self) {
        self.reset_capture();
        self.reset_playback();
    }

    /// Remote Telegram PCM -> broker microphone. Pair only adjacent
    /// 10 ms slots whose transport-derived absolute deadlines remain valid.
    /// The first half's budget is never renewed by pairing or processing.
    pub fn capture_remote(
        &mut self,
        tick: u64,
        samples: [i16; 480],
        deadline: Instant,
    ) -> CaptureDisposition {
        if self.is_closed() {
            return CaptureDisposition::Closed;
        }
        if let Some(previous) = self.last_capture {
            if tick <= previous {
                return CaptureDisposition::Dropped;
            }
            if previous.checked_add(1) != Some(tick) {
                self.reset_capture();
            }
        }
        self.last_capture = Some(tick);
        let now = Instant::now();
        if now >= deadline {
            self.reset_capture();
            return CaptureDisposition::Dropped;
        }
        if self
            .pending_capture
            .as_ref()
            .is_some_and(|(first_deadline, _)| now >= *first_deadline)
        {
            // Old first half is unusable; the still-current second slot can
            // begin a fresh pair, with cleared old filter history.
            self.reset_capture();
        }
        let mut half = [0; 160];
        for (output, group) in half.iter_mut().zip(samples.chunks_exact(3)) {
            for sample in group {
                self.down.push(*sample);
            }
            *output = self.down.get(&DOWN);
        }
        if Instant::now() >= deadline {
            self.reset_capture();
            return CaptureDisposition::Dropped;
        }
        let Some((first_deadline, first)) = self.pending_capture.take() else {
            self.pending_capture = Some((deadline, half));
            return CaptureDisposition::Buffered;
        };
        let mut input = [0; 320];
        input[..160].copy_from_slice(&first);
        input[160..].copy_from_slice(&half);
        if self
            .endpoint
            .capture_until(input, first_deadline.min(deadline))
        {
            CaptureDisposition::Submitted
        } else {
            self.reset_capture();
            if self.is_closed() {
                CaptureDisposition::Closed
            } else {
                CaptureDisposition::Dropped
            }
        }
    }

    pub fn playback_epoch(&self) -> Option<u64> {
        self.endpoint.playback_epoch()
    }

    /// Broker playout -> remote Telegram PCM. Interpolate once, then supply
    /// exactly one 10 ms half at each native tick. Interruption, queue lock
    /// contention and discontinuities drop any unhanded old half.
    pub fn playback_local(&mut self, tick: u64) -> Playback48k {
        let epoch = self.playback_epoch();
        if let Some(previous) = self.last_playback {
            if tick <= previous {
                // Do not authorize another physical push for a replayed slot.
                return self.frame(tick, None, [0; 480]);
            }
            if previous.checked_add(1) != Some(tick) {
                self.reset_playback();
            }
        }
        self.last_playback = Some(tick);
        if epoch != self.rendered_epoch {
            self.reset_playback();
        }
        let Some(epoch) = epoch else {
            self.reset_playback();
            return self.frame(tick, None, [0; 480]);
        };
        if let Some(samples) = self.pending_playback.take() {
            return self.frame(tick, Some(epoch), samples);
        }
        let Some(frame) = self.endpoint.pull_playback() else {
            self.reset_playback();
            return self.frame(tick, Some(epoch), [0; 480]);
        };
        if self.rendered_epoch != Some(frame.epoch) {
            self.reset_playback();
        }
        self.rendered_epoch = Some(frame.epoch);
        let mut output = [0; 960];
        for (pair, sample) in output.chunks_exact_mut(2).zip(frame.samples) {
            self.up.push(sample);
            pair[0] = self.up.get(&UP);
            self.up.push(0);
            pair[1] = self.up.get(&UP);
        }
        let mut first = [0; 480];
        let mut second = [0; 480];
        first.copy_from_slice(&output[..480]);
        second.copy_from_slice(&output[480..]);
        self.pending_playback = Some(second);
        self.frame(tick, Some(frame.epoch), first)
    }

    /// Consume the exact most recent tick immediately before actual native
    /// push. A stale, replayed or unavailable epoch returns None; the
    /// transport may supply explicit silence or terminate, never old samples.
    pub fn take_current(&self, frame: Playback48k) -> Option<[i16; 480]> {
        let epoch = frame.epoch?;
        (Arc::ptr_eq(&self.origin, &frame.origin)
            && self.render_revision == frame.revision
            && self.last_playback == Some(frame.tick)
            && self.playback_epoch() == Some(epoch))
        .then_some(frame.samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech_to_speech::media::{AdmittedCallMedia, admitted_call_media};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn test_deadline() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }

    fn bridge() -> (Pcm48kBridge, AdmittedCallMedia, CancellationToken) {
        let owner = CancellationToken::new();
        let (endpoint, driver) = admitted_call_media("fixture", &owner).unwrap();
        (Pcm48kBridge::new(endpoint), driver, owner)
    }

    #[test]
    fn gpt_live_pcm48k_capture_pairs_only_adjacent_slots_and_revocation_closes() {
        let (mut bridge, mut driver, owner) = bridge();
        assert_eq!(
            bridge.capture_remote(10, [1000; 480], test_deadline()),
            CaptureDisposition::Buffered
        );
        assert_eq!(
            bridge.capture_remote(10, [9000; 480], test_deadline()),
            CaptureDisposition::Dropped
        );
        assert!(driver.capture.try_recv().is_err());
        // A gap discards the old half and resets its filter history.
        assert_eq!(
            bridge.capture_remote(12, [-2000; 480], test_deadline()),
            CaptureDisposition::Buffered
        );
        assert_eq!(
            bridge.capture_remote(13, [-2000; 480], test_deadline()),
            CaptureDisposition::Submitted
        );
        let (_, samples) = driver.capture.try_recv().unwrap();
        assert!(
            samples[100..]
                .iter()
                .all(|&s| (i32::from(s) + 2000).abs() <= 2)
        );
        assert!(driver.capture.try_recv().is_err());
        owner.cancel();
        assert!(bridge.is_closed());
        assert_eq!(
            bridge.capture_remote(14, [1; 480], test_deadline()),
            CaptureDisposition::Closed
        );
        let closed = bridge.playback_local(14);
        assert!(bridge.take_current(closed).is_none());
    }

    #[test]
    fn gpt_live_pcm48k_capture_preserves_earliest_transport_deadline() {
        let (mut bridge, mut driver, _owner) = bridge();
        let first = Instant::now() + Duration::from_millis(80);
        let second = first + Duration::from_millis(10);
        assert_eq!(
            bridge.capture_remote(1, [1000; 480], first),
            CaptureDisposition::Buffered
        );
        assert_eq!(
            bridge.capture_remote(2, [1000; 480], second),
            CaptureDisposition::Submitted
        );
        let (actual, _) = driver.capture.try_recv().unwrap();
        assert_eq!(actual, first);
        // The second half may be more urgent instead.
        let first = Instant::now() + Duration::from_millis(90);
        let second = first - Duration::from_millis(10);
        assert_eq!(
            bridge.capture_remote(3, [1000; 480], first),
            CaptureDisposition::Buffered
        );
        assert_eq!(
            bridge.capture_remote(4, [1000; 480], second),
            CaptureDisposition::Submitted
        );
        let (actual, _) = driver.capture.try_recv().unwrap();
        assert_eq!(actual, second);
    }

    #[tokio::test]
    async fn gpt_live_pcm48k_capture_expired_half_is_never_restamped() {
        let (mut bridge, mut driver, _owner) = bridge();
        let first = Instant::now() + Duration::from_millis(200);
        assert_eq!(
            bridge.capture_remote(1, [7000; 480], first),
            CaptureDisposition::Buffered
        );
        tokio::time::sleep_until(first.into()).await;
        // A fresh second slice alone cannot revive the expired first.
        assert_eq!(
            bridge.capture_remote(2, [-2000; 480], test_deadline()),
            CaptureDisposition::Buffered
        );
        assert!(driver.capture.try_recv().is_err());
        assert_eq!(
            bridge.capture_remote(3, [-2000; 480], test_deadline()),
            CaptureDisposition::Submitted
        );
        let (_, samples) = driver.capture.try_recv().unwrap();
        assert!(
            samples[100..]
                .iter()
                .all(|&s| (i32::from(s) + 2000).abs() <= 2)
        );
        assert_eq!(
            bridge.capture_remote(4, [1000; 480], test_deadline()),
            CaptureDisposition::Buffered
        );
        let expired = Instant::now() - Duration::from_millis(1);
        assert_eq!(
            bridge.capture_remote(5, [1000; 480], expired),
            CaptureDisposition::Dropped
        );
        assert!(driver.capture.try_recv().is_err());
    }

    #[test]
    fn gpt_live_pcm48k_interruption_invalidates_unhanded_frame_and_cached_half() {
        let (mut bridge, driver, _owner) = bridge();
        driver.output(&[4000; 480]).unwrap();
        let first = bridge.playback_local(1);
        let first_epoch = first.epoch().unwrap();
        driver.interrupt();
        assert_ne!(bridge.playback_epoch(), Some(first_epoch));
        assert!(bridge.take_current(first).is_none());
        // No stale second half or FIR tail even though its source was pulled.
        let empty = bridge.playback_local(2);
        assert_eq!(bridge.take_current(empty).unwrap(), [0; 480]);

        driver.output(&[-3000; 480]).unwrap();
        let unhanded = bridge.playback_local(3);
        let second = bridge.playback_local(4);
        assert!(bridge.take_current(unhanded).is_none());
        let second = bridge.take_current(second).unwrap();
        assert!(second.iter().all(|&s| (i32::from(s) + 3000).abs() <= 2));
        let duplicate = bridge.playback_local(4);
        assert!(bridge.take_current(duplicate).is_none());
        bridge.close();
        assert!(bridge.is_closed());
    }

    #[test]
    fn gpt_live_pcm48k_playback_rejects_foreign_origin_and_pre_reset_frame() {
        let (mut first, first_driver, _first_owner) = bridge();
        let (mut second, second_driver, _second_owner) = bridge();
        first_driver.output(&[1111; 480]).unwrap();
        second_driver.output(&[2222; 480]).unwrap();
        let foreign = first.playback_local(9);
        let current = second.playback_local(9);
        assert_eq!(foreign.epoch(), current.epoch());
        assert!(second.take_current(foreign).is_none());
        second.reset();
        assert!(second.take_current(current).is_none());

        // Reset discarded the split half, but a subsequent fresh source
        // frame remains playable under the same provider epoch.
        second_driver.output(&[3333; 480]).unwrap();
        let fresh = second.playback_local(10);
        assert!(second.take_current(fresh).is_some());
        let tail = second.playback_local(11);
        let tail = second.take_current(tail).unwrap();
        assert!(tail.iter().all(|&s| (i32::from(s) - 3333).abs() <= 2));
    }

    fn tone(frequency: f64, index: usize, rate: f64) -> i16 {
        (10_000.0 * (2.0 * std::f64::consts::PI * frequency * index as f64 / rate).sin()).round()
            as i16
    }

    fn rms(values: &[i16]) -> f64 {
        (values.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / values.len() as f64).sqrt()
    }

    fn capture_tone(frequency: f64) -> Vec<i16> {
        let (mut bridge, mut driver, _owner) = bridge();
        let mut result = Vec::new();
        for tick in 0..20 {
            let samples = std::array::from_fn(|i| tone(frequency, tick * 480 + i, 48_000.0));
            let result_code = bridge.capture_remote(tick as u64, samples, test_deadline());
            if tick % 2 == 1 {
                assert_eq!(result_code, CaptureDisposition::Submitted);
                let (_, samples) = driver.capture.try_recv().unwrap();
                if tick > 3 {
                    result.extend(samples);
                }
            } else {
                assert_eq!(result_code, CaptureDisposition::Buffered);
            }
        }
        result
    }

    #[test]
    fn gpt_live_pcm48k_capture_rejects_aliasing_across_frames() {
        let pass = rms(&capture_tone(1_000.0));
        let stop = rms(&capture_tone(10_000.0));
        assert!(
            pass > 6_500.0 && pass < 7_500.0,
            "capture passband RMS {pass}"
        );
        assert!(
            stop < pass * 0.02,
            "out-of-band tone folded into capture: {stop}"
        );
    }

    fn magnitude(values: &[i16], frequency: f64) -> f64 {
        let (real, imag) = values
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(re, im), (i, sample)| {
                let angle = 2.0 * std::f64::consts::PI * frequency * i as f64 / 48_000.0;
                (
                    re + f64::from(*sample) * angle.cos(),
                    im + f64::from(*sample) * angle.sin(),
                )
            });
        2.0 * real.hypot(imag) / values.len() as f64
    }

    #[test]
    fn gpt_live_pcm48k_playback_filters_interpolation_images_without_frame_gaps() {
        let (mut bridge, driver, _owner) = bridge();
        let mut result = Vec::new();
        for pair in 0..10 {
            let input =
                std::array::from_fn::<_, 480, _>(|i| tone(2_000.0, pair * 480 + i, 24_000.0));
            driver.output(&input).unwrap();
            for half in 0..2 {
                let frame = bridge.playback_local((pair * 2 + half) as u64);
                let samples = bridge.take_current(frame).unwrap();
                if pair > 0 {
                    result.extend(samples);
                }
            }
        }
        let fundamental = magnitude(&result, 2_000.0);
        let image = magnitude(&result, 22_000.0);
        assert!(
            fundamental > 9_000.0 && fundamental < 11_000.0,
            "playback gain {fundamental}"
        );
        assert!(image < fundamental * 0.02, "interpolation image {image}");
    }
}
