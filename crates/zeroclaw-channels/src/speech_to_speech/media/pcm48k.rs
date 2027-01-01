//! Fixed-rate PCM bridge between a 48 kHz, 10 ms mono transport (such as
//! tgcalls) and one already-admitted provider media endpoint. No transport
//! authentication, native dependency or second call owner.

use super::{MarkerConfirmation, MediaEndpoint, PlaybackMarker, PlaybackOffer, PurgeRequest};
use std::{num::NonZeroU64, sync::Arc, time::Instant};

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
    provider_audio: bool,
    marker: Option<PlaybackMarker>,
    offer: Option<PlaybackOffer>,
}

impl Playback48k {
    pub fn epoch(&self) -> Option<u64> {
        self.epoch
    }
}

/// Native owner control for one exact broker playback epoch. Pending
/// physical purge is distinct from ordinary loss or queue contention.
pub enum NativePlaybackState {
    Ready(u64),
    Purge(NativePurge),
}

/// Opaque request bound to this exact bridge. A receipt from another
/// call/bridge cannot acknowledge it even when its epoch numbers match.
pub struct NativePurge {
    request: PurgeRequest,
    origin: Arc<()>,
}

impl NativePurge {
    pub fn from_epoch(&self) -> u64 {
        self.request.from_epoch
    }

    pub fn to_epoch(&self) -> u64 {
        self.request.to_epoch
    }

    pub fn requested_at(&self) -> Instant {
        self.request.requested_at
    }
}

/// An exact current transport frame and an optional move-only consumption
/// fence. The sole native call owner must associate the fence with its
/// successful native enqueue sequence, then wait for actual consumption.
pub struct NativePlayback48k {
    pub samples: [i16; 480],
    // Every provider PCM half, not merely the fence, must survive the
    // actual native enqueue. Dropping an unoffered frame records loss.
    offer: Option<PlaybackOffer>,
    consumption: Option<PlaybackConsumption>,
}
impl NativePlayback48k {
    /// Only an actual provider half (including all-zero PCM), or an exact
    /// consumption fence, needs a native enqueue. Guardless idle silence
    /// is supplied by the native recorder on underrun and needs no receipt.
    pub fn needs_native_enqueue(&self) -> bool {
        self.offer.is_some() || self.consumption.is_some()
    }

    pub fn has_consumption_fence(&self) -> bool {
        self.consumption.is_some()
    }

    /// Called only after native enqueue returns its exact accepted sequence.
    /// Merely rendering or taking the frame does not prove enqueue.
    pub fn mark_enqueued(mut self, sequence: NonZeroU64) -> Option<PlaybackConsumption> {
        if let Some(offer) = self.offer.take() {
            offer.accepted();
        }
        self.consumption.take().map(|mut fence| {
            fence.sequence = Some(sequence);
            fence
        })
    }
}

/// Cannot be synthesized from an alias, tick or native sequence number.
pub struct PlaybackConsumption {
    marker: PlaybackMarker,
    epoch: u64,
    origin: Arc<()>,
    revision: u64,
    sequence: Option<NonZeroU64>,
}

/// One native confirmation attempt. Contention preserves the same move-only
/// receipt; an exact pending physical purge retires it, never consumes it.
pub enum PlaybackConfirmation {
    Confirmed,
    RetiredByPurge,
    Pending(PlaybackConsumption),
    Invalid,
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
    pending_half_expired: u64,
    pending_half_nonadjacent: u64,
    up: Fir<65>,
    pending_playback: Option<([i16; 480], Option<PlaybackMarker>)>,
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
            pending_half_expired: 0,
            pending_half_nonadjacent: 0,
            up: Fir::default(),
            pending_playback: None,
            last_playback: None,
            rendered_epoch: None,
            origin: Arc::new(()),
            render_revision: 0,
        }
    }

    /// Immutable playback receipt mode selected at call admission.
    pub fn is_tracked(&self) -> bool {
        self.endpoint.is_tracked()
    }

    pub fn is_closed(&self) -> bool {
        self.endpoint.is_closed()
    }

    pub fn close(&self) {
        self.endpoint.close();
    }

    /// Per-call loss counts (expired first half, nonadjacent local slot).
    /// Sample once on close, never log while pacing PCM.
    pub fn capture_half_losses(&self) -> (u64, u64) {
        (self.pending_half_expired, self.pending_half_nonadjacent)
    }

    /// Drop an incomplete or stale capture pair without resetting unrelated
    /// outgoing playback, whose tracked fence must keep its own revision.
    pub fn reset_capture(&mut self) {
        self.down = Fir::default();
        self.pending_capture = None;
    }

    fn reset_playback(&mut self) {
        self.up = Fir::default();
        if self.pending_playback.take().is_some()
            && self.endpoint.is_tracked()
            && let Some(epoch) = self.rendered_epoch
        {
            self.endpoint.note_playback_loss(epoch);
        }
        self.rendered_epoch = None;
        self.render_revision = self.render_revision.wrapping_add(1);
    }

    fn frame(
        &self,
        tick: u64,
        epoch: Option<u64>,
        samples: [i16; 480],
        marker: Option<PlaybackMarker>,
        provider_audio: bool,
    ) -> Playback48k {
        Playback48k {
            samples,
            epoch,
            tick,
            origin: self.origin.clone(),
            revision: self.render_revision,
            provider_audio,
            marker,
            offer: epoch
                .filter(|_| provider_audio && self.endpoint.is_tracked())
                .map(|epoch| self.endpoint.playback_offer(epoch)),
        }
    }

    /// Explicit local discontinuity (e.g. known native queue gap). Last
    /// consumed tick remains monotonic, so reset cannot authorize a replay.
    pub fn reset(&mut self) {
        self.reset_capture();
        self.reset_playback();
    }

    /// Remote transport PCM -> broker microphone. Pair only adjacent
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
                if self.pending_capture.is_some() {
                    self.pending_half_nonadjacent = self.pending_half_nonadjacent.saturating_add(1);
                }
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
            self.pending_half_expired = self.pending_half_expired.saturating_add(1);
            self.reset_capture();
        }
        let mut half = [0; 160];
        for (output, group) in half.iter_mut().zip(samples.as_chunks::<3>().0) {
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

    /// Read the exact pending purge before a native owner renders/pushes.
    /// None denotes unavailable or closed, never permission to send.
    pub fn native_playback_state(&self) -> Option<NativePlaybackState> {
        let (epoch, pending) = self.endpoint.native_playback_state()?;
        Some(match pending {
            Some(request) => NativePlaybackState::Purge(NativePurge {
                request,
                origin: self.origin.clone(),
            }),
            None => NativePlaybackState::Ready(epoch),
        })
    }

    /// Called only after the sole native owner confirms physical FIFO purge.
    /// False means lock contention: retry only this acknowledgement, not the
    /// native purge. A stale request is an error, not a successful drain.
    pub fn acknowledge_native_purge(&mut self, purge: &NativePurge) -> anyhow::Result<bool> {
        anyhow::ensure!(
            Arc::ptr_eq(&self.origin, &purge.origin),
            "foreign native playback purge"
        );
        // The physical owner has already discarded its old native fence.
        // Retire the bridge's split half before publishing purge ACK.
        if self.rendered_epoch == Some(purge.from_epoch()) {
            self.reset_playback();
        }
        self.endpoint.acknowledge_native_purge(purge.request)
    }

    /// A contiguous slot withheld while the physical FIFO is full.
    /// Keep the unsubmitted half only in the same ready epoch. No frame is
    /// dequeued, offered, or consumed here.
    pub fn pause_native_playback(&mut self, tick: u64, epoch: u64) {
        if self.last_playback.is_some_and(|previous| tick <= previous) {
            return;
        }
        let contiguous = self
            .last_playback
            .is_some_and(|previous| previous.checked_add(1) == Some(tick));
        self.last_playback = Some(tick);
        if !contiguous || self.rendered_epoch != Some(epoch) || self.playback_epoch() != Some(epoch)
        {
            self.reset_playback();
        }
    }

    /// Broker playout -> remote transport PCM. Interpolate once, then supply
    /// exactly one 10 ms half at each native tick. Interruption, queue lock
    /// contention and discontinuities drop any unhanded old half.
    pub fn playback_local(&mut self, tick: u64) -> Playback48k {
        let epoch = self.playback_epoch();
        if let Some(previous) = self.last_playback {
            if tick <= previous {
                // Do not authorize another physical push for a replayed slot.
                return self.frame(tick, None, [0; 480], None, false);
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
            return self.frame(tick, None, [0; 480], None, false);
        };
        if let Some((samples, marker)) = self.pending_playback.take() {
            return self.frame(tick, Some(epoch), samples, marker, true);
        }
        let Some(frame) = self.endpoint.pull_playback() else {
            // Ordinary empty/silence slots must not invalidate a fence
            // already handed to the native queue. Real discontinuities above
            // still advance revision and invalidate it.
            if self.endpoint.is_tracked() {
                self.up = Fir::default();
                self.rendered_epoch = Some(epoch);
            } else {
                self.reset_playback();
            }
            return self.frame(tick, Some(epoch), [0; 480], None, false);
        };
        if self.rendered_epoch != Some(frame.epoch) {
            self.reset_playback();
        }
        self.rendered_epoch = Some(frame.epoch);
        let mut output = [0; 960];
        for (pair, sample) in output.as_chunks_mut::<2>().0.iter_mut().zip(frame.samples) {
            self.up.push(sample);
            pair[0] = self.up.get(&UP);
            self.up.push(0);
            pair[1] = self.up.get(&UP);
        }
        let mut first = [0; 480];
        let mut second = [0; 480];
        first.copy_from_slice(&output[..480]);
        second.copy_from_slice(&output[480..]);
        self.pending_playback = Some((second, frame.marker));
        self.frame(tick, Some(frame.epoch), first, None, true)
    }

    /// Consume the exact most recent tick immediately before actual native
    /// push. A stale, replayed or unavailable epoch returns None; the
    /// transport may supply explicit silence or terminate, never old samples.
    pub fn take_current(&self, frame: Playback48k) -> Option<[i16; 480]> {
        if self.endpoint.is_tracked() {
            return None;
        }
        let epoch = frame.epoch?;
        if !Arc::ptr_eq(&self.origin, &frame.origin)
            || self.render_revision != frame.revision
            || self.last_playback != Some(frame.tick)
            || self.playback_epoch() != Some(epoch)
        {
            return None;
        }
        // Legacy mode never creates a tracked offer or consumption fence.
        Some(frame.samples)
    }

    /// Native FIFO handoff for legacy providers. The native recorder already
    /// emits underrun silence; never enqueue fabricated idle samples. Actual
    /// provider frames (including all-zero PCM) keep normal epoch validation.
    pub fn take_current_provider_audio(&self, frame: Playback48k) -> Option<[i16; 480]> {
        if !frame.provider_audio {
            return None;
        }
        self.take_current(frame)
    }

    /// Preserve the fence only on the second 10 ms half of the exact final
    /// 20 ms frame. Legacy mode cannot take a tracked offer or acknowledge
    /// its consumption.
    pub fn take_current_tracked(&self, frame: Playback48k) -> Option<NativePlayback48k> {
        if !self.endpoint.is_tracked() {
            return None;
        }
        let epoch = frame.epoch?;
        if !Arc::ptr_eq(&self.origin, &frame.origin) {
            return None;
        }
        if self.render_revision != frame.revision
            || self.last_playback != Some(frame.tick)
            || self.playback_epoch() != Some(epoch)
        {
            return None; // the issued offer's guard records loss
        }
        Some(NativePlayback48k {
            samples: frame.samples,
            offer: frame.offer,
            consumption: frame.marker.map(|marker| PlaybackConsumption {
                marker,
                epoch,
                origin: frame.origin,
                revision: frame.revision,
                sequence: None,
            }),
        })
    }

    /// Only the native owner can call this after the ABI reports the exact
    /// enqueue sequence consumed, with no intervening loss/flush. Not proof
    /// of remote hearing. A stale or cross-call fence fails and is dropped.
    pub fn confirm_consumed(&self, receipt: PlaybackConsumption, consumed_through: u64) -> bool {
        matches!(
            self.try_confirm_consumed(receipt, consumed_through),
            PlaybackConfirmation::Confirmed
        )
    }

    pub fn try_confirm_consumed(
        &self,
        receipt: PlaybackConsumption,
        consumed_through: u64,
    ) -> PlaybackConfirmation {
        if !self.endpoint.is_tracked()
            || !receipt
                .sequence
                .is_some_and(|seq| consumed_through >= seq.get())
            || !Arc::ptr_eq(&self.origin, &receipt.origin)
            || self.render_revision != receipt.revision
        {
            return PlaybackConfirmation::Invalid;
        }
        match self
            .endpoint
            .confirm_playback(receipt.epoch, receipt.marker)
        {
            MarkerConfirmation::Confirmed => PlaybackConfirmation::Confirmed,
            MarkerConfirmation::RetiredByPurge => PlaybackConfirmation::RetiredByPurge,
            MarkerConfirmation::Invalid => PlaybackConfirmation::Invalid,
            MarkerConfirmation::Pending(marker) => {
                PlaybackConfirmation::Pending(PlaybackConsumption { marker, ..receipt })
            }
        }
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
    fn native_capacity_pause_preserves_the_unsubmitted_half_in_the_current_epoch() {
        let (mut delayed, driver, _) = bridge();
        let (mut reference, reference_driver, _) = bridge();
        driver.output(&[1700; 480]).unwrap();
        reference_driver.output(&[1700; 480]).unwrap();
        let first = delayed.playback_local(1);
        assert!(delayed.take_current_provider_audio(first).is_some());
        let reference_first = reference.playback_local(1);
        assert!(
            reference
                .take_current_provider_audio(reference_first)
                .is_some()
        );
        let epoch = delayed.playback_epoch().unwrap();
        delayed.pause_native_playback(2, epoch);
        delayed.pause_native_playback(3, epoch);
        let resumed = delayed.playback_local(4);
        let second = reference.playback_local(2);
        assert_eq!(
            delayed.take_current_provider_audio(resumed).unwrap(),
            reference.take_current_provider_audio(second).unwrap()
        );
    }

    #[test]
    fn native_capacity_pause_does_not_preserve_split_across_gap_or_revocation() {
        for mode in 0..3 {
            let (mut bridge, driver, owner) = bridge();
            driver.output(&[1700; 480]).unwrap();
            let first = bridge.playback_local(1);
            assert!(bridge.take_current_provider_audio(first).is_some());
            let epoch = bridge.playback_epoch().unwrap();
            let next = match mode {
                0 => {
                    bridge.pause_native_playback(3, epoch);
                    4
                }
                1 => {
                    bridge.pause_native_playback(2, epoch + 1);
                    3
                }
                _ => {
                    bridge.pause_native_playback(2, epoch);
                    owner.cancel();
                    3
                }
            };
            let frame = bridge.playback_local(next);
            assert!(bridge.take_current_provider_audio(frame).is_none());
        }
    }

    #[test]
    fn native_explicit_purge_retires_old_split_and_rejects_stale_ack() {
        use crate::speech_to_speech::media::{PlaybackMode, admitted_native_call_media};

        let owner = CancellationToken::new();
        let (endpoint, driver) =
            admitted_native_call_media("fixture", &owner, PlaybackMode::Legacy, Arc::new(()), 1)
                .unwrap();
        let mut native_bridge = Pcm48kBridge::new(endpoint);
        driver.output(&[1000; 480]).unwrap();
        let first = native_bridge.playback_local(1);
        assert!(native_bridge.take_current_provider_audio(first).is_some());
        native_bridge.pause_native_playback(2, 0);
        driver.interrupt_from_provider().unwrap();
        let Some(NativePlaybackState::Purge(request)) = native_bridge.native_playback_state()
        else {
            panic!("native cut absent");
        };
        assert_eq!((request.from_epoch(), request.to_epoch()), (0, 1));
        let second = native_bridge.playback_local(3);
        assert!(native_bridge.take_current_provider_audio(second).is_none());
        driver.output(&[-2000; 480]).unwrap();
        assert!(native_bridge.acknowledge_native_purge(&request).unwrap());
        let actual = native_bridge.playback_local(4);
        let actual = native_bridge.take_current_provider_audio(actual).unwrap();
        let (mut reference, reference_driver, _) = bridge();
        reference_driver.output(&[-2000; 480]).unwrap();
        let expected = reference.playback_local(1);
        assert_eq!(
            actual,
            reference.take_current_provider_audio(expected).unwrap()
        );

        driver.interrupt_from_provider().unwrap();
        let Some(NativePlaybackState::Purge(new_request)) = native_bridge.native_playback_state()
        else {
            panic!("second native cut absent");
        };
        assert_eq!((new_request.from_epoch(), new_request.to_epoch()), (1, 2));
        assert!(native_bridge.acknowledge_native_purge(&request).is_err());
        // Existing loss/close paths cannot be relabeled as a recovery.
        driver.interrupt();
        assert!(
            native_bridge
                .acknowledge_native_purge(&new_request)
                .is_err()
        );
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
    fn legacy_native_handoff_skips_idle_but_preserves_actual_provider_zeroes() {
        let (mut bridge, driver, _owner) = bridge();
        // Repeated idle slots must never fill the independently paced native FIFO.
        for tick in 1..=128 {
            let idle = bridge.playback_local(tick);
            assert!(bridge.take_current_provider_audio(idle).is_none());
        }
        driver.output(&[0; 480]).unwrap();
        for tick in [129, 130] {
            let actual = bridge.playback_local(tick);
            assert_eq!(bridge.take_current_provider_audio(actual), Some([0; 480]));
        }
        let idle = bridge.playback_local(131);
        assert!(bridge.take_current_provider_audio(idle).is_none());
        driver.output(&[2000; 480]).unwrap();
        let retired = bridge.playback_local(132);
        driver.interrupt();
        assert!(bridge.take_current_provider_audio(retired).is_none());
        let idle = bridge.playback_local(133);
        assert!(bridge.take_current_provider_audio(idle).is_none());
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

#[cfg(test)]
mod consumption_tests {
    use super::*;
    use crate::speech_to_speech::media::{AdmittedCallMedia, admitted_tracked_call_media};
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    fn bridge() -> (Pcm48kBridge, AdmittedCallMedia, CancellationToken) {
        let owner = CancellationToken::new();
        let (endpoint, driver) = admitted_tracked_call_media("fence", &owner).unwrap();
        (Pcm48kBridge::new(endpoint), driver, owner)
    }

    fn tick(bridge: &mut Pcm48kBridge, tick: u64) -> Option<PlaybackConsumption> {
        let frame = bridge.playback_local(tick);
        bridge
            .take_current_tracked(frame)
            .unwrap()
            .mark_enqueued(NonZeroU64::new(tick).unwrap())
    }

    #[test]
    fn native_capacity_pause_preserves_tracked_fence_until_consumed() {
        let (mut bridge, driver, _) = bridge();
        driver.output(&[25; 480]).unwrap();
        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        assert!(tick(&mut bridge, 1).is_none());
        assert!(tick(&mut bridge, 2).is_none());
        assert!(tick(&mut bridge, 3).is_none());
        let epoch = bridge.playback_epoch().unwrap();
        bridge.pause_native_playback(4, epoch);
        bridge.pause_native_playback(5, epoch);
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        let last = bridge.playback_local(6);
        let last = bridge.take_current_tracked(last).unwrap();
        assert!(last.has_consumption_fence());
        let fence = last.mark_enqueued(NonZeroU64::new(4).unwrap()).unwrap();
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(bridge.confirm_consumed(fence, 4));
        assert_eq!(receipt.try_recv(), Ok(()));
    }

    #[test]
    fn tracked_native_cut_retires_exact_old_marker_and_preserves_next_response() {
        use crate::speech_to_speech::media::{PlaybackMode, admitted_native_call_media};
        use tokio::sync::oneshot;

        for confirm_before_cut in [false, true] {
            let owner = CancellationToken::new();
            let (endpoint, driver) = admitted_native_call_media(
                "fixture",
                &owner,
                PlaybackMode::Tracked,
                Arc::new(()),
                1,
            )
            .unwrap();
            let mut bridge = Pcm48kBridge::new(endpoint);
            let (consumed, mut old) = oneshot::channel();
            driver.finish_turn_tracked(consumed).unwrap();
            assert!(tick(&mut bridge, 1).is_none());
            let mut fence = tick(&mut bridge, 2);
            if confirm_before_cut {
                assert!(matches!(
                    bridge.try_confirm_consumed(fence.take().unwrap(), 2),
                    PlaybackConfirmation::Confirmed
                ));
                assert_eq!(old.try_recv(), Ok(()));
            }
            let (purged, mut cut) = oneshot::channel();
            driver.interrupt_tracked(purged).unwrap();
            if !confirm_before_cut {
                // The provider may own the queue lock on the native tick.
                let lock = bridge.endpoint.playback.queue.lock().unwrap();
                let PlaybackConfirmation::Pending(receipt) =
                    bridge.try_confirm_consumed(fence.take().unwrap(), 2)
                else {
                    panic!("receipt must survive contention");
                };
                drop(lock);
                assert!(matches!(
                    bridge.try_confirm_consumed(receipt, 2),
                    PlaybackConfirmation::RetiredByPurge
                ));
                assert!(matches!(
                    old.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                ));
            }
            let Some(NativePlaybackState::Purge(request)) = bridge.native_playback_state() else {
                panic!("exact physical purge not requested");
            };
            assert!(matches!(
                cut.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            // Fixture physical owner: real native ACK is tested by the ABI4
            // wrapper; this bridge test does not prove hardware consumption.
            assert!(bridge.acknowledge_native_purge(&request).unwrap());
            assert_eq!(cut.try_recv(), Ok(()));
            let (consumed, mut new) = oneshot::channel();
            driver.finish_turn_tracked(consumed).unwrap();
            assert!(tick(&mut bridge, 3).is_none());
            let fence = tick(&mut bridge, 4).unwrap();
            assert!(bridge.confirm_consumed(fence, 4));
            assert_eq!(new.try_recv(), Ok(()));
        }
    }

    #[test]
    fn tracked_native_cut_distinguishes_current_loss_from_late_old_offer() {
        use crate::speech_to_speech::media::{PlaybackMode, admitted_native_call_media};
        use tokio::sync::oneshot;

        for cut_before_drop in [false, true] {
            let owner = CancellationToken::new();
            let (endpoint, driver) = admitted_native_call_media(
                "fixture",
                &owner,
                PlaybackMode::Tracked,
                Arc::new(()),
                1,
            )
            .unwrap();
            let mut bridge = Pcm48kBridge::new(endpoint);
            driver.output(&[1; 480]).unwrap();
            let first = bridge.playback_local(1);
            let offer = bridge.take_current_tracked(first).unwrap();
            let (purged, mut cut) = oneshot::channel();
            if cut_before_drop {
                // Actual old frame was selected just before the provider
                // cut, then skipped before native enqueue. It cannot poison
                // the new response, but this is not proof of consumption.
                driver.interrupt_tracked(purged).unwrap();
                drop(offer);
                let Some(NativePlaybackState::Purge(request)) = bridge.native_playback_state()
                else {
                    panic!("exact purge absent");
                };
                assert!(bridge.acknowledge_native_purge(&request).unwrap());
                assert_eq!(cut.try_recv(), Ok(()));
                let (consumed, mut receipt) = oneshot::channel();
                driver.finish_turn_tracked(consumed).unwrap();
                assert!(tick(&mut bridge, 2).is_none());
                let marker = tick(&mut bridge, 3).unwrap();
                assert!(bridge.confirm_consumed(marker, 3));
                assert_eq!(receipt.try_recv(), Ok(()));
            } else {
                // A genuine loss before the cut must fail closed.
                drop(offer);
                assert!(driver.interrupt_tracked(purged).is_err());
            }
        }
    }

    #[test]
    fn tracked_idle_does_not_require_native_enqueue_but_provider_zeroes_and_fence_do() {
        let (mut bridge, driver, _) = bridge();
        // Exceed the ABI3 native queue of 32 ten-millisecond frames even if
        // its recorder drains nothing. Guardless silence needs no enqueue.
        for slot in 1..=128 {
            let frame = bridge.playback_local(slot);
            let native = bridge.take_current_tracked(frame).unwrap();
            assert!(!native.needs_native_enqueue());
            assert!(!native.has_consumption_fence());
        }

        // Identical all-zero PCM can be actual provider content. Preserve
        // its provenance rather than testing whether the samples are zero.
        driver.output(&[0; 480]).unwrap();
        for (slot, accepted) in [(129, 1), (130, 2)] {
            let frame = bridge.playback_local(slot);
            let native = bridge.take_current_tracked(frame).unwrap();
            assert!(native.needs_native_enqueue());
            assert!(!native.has_consumption_fence());
            assert!(
                native
                    .mark_enqueued(NonZeroU64::new(accepted).unwrap())
                    .is_none()
            );
        }

        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        let first = bridge.playback_local(131);
        let first = bridge.take_current_tracked(first).unwrap();
        assert!(first.needs_native_enqueue() && !first.has_consumption_fence());
        assert!(first.mark_enqueued(NonZeroU64::new(3).unwrap()).is_none());
        let last = bridge.playback_local(132);
        let last = bridge.take_current_tracked(last).unwrap();
        assert!(last.needs_native_enqueue() && last.has_consumption_fence());
        let fence = last.mark_enqueued(NonZeroU64::new(4).unwrap()).unwrap();

        // Idle slots cannot fabricate acceptance or consumption of the
        // outstanding fence, even with a slow/stopped recorder.
        for slot in 133..=260 {
            let frame = bridge.playback_local(slot);
            let native = bridge.take_current_tracked(frame).unwrap();
            assert!(!native.needs_native_enqueue());
            assert!(matches!(
                receipt.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
        }
        assert!(bridge.confirm_consumed(fence, 4));
        assert_eq!(receipt.try_recv(), Ok(()));
    }

    #[test]
    fn tracked_playback_fence_follows_padding_and_second_half_then_native_receipt() {
        let (mut bridge, driver, _) = bridge();
        driver.output(&[61; 500]).unwrap();
        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        // Two padded audio frames plus one silent filter-tail fence frame.
        for n in 1..6 {
            assert!(tick(&mut bridge, n).is_none());
            assert!(matches!(
                receipt.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
        }
        let fence = tick(&mut bridge, 6).unwrap();
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        // Normal empty/silence slots while native drains are not a reset.
        assert!(tick(&mut bridge, 7).is_none());
        assert!(bridge.confirm_consumed(fence, 6));
        assert_eq!(receipt.try_recv(), Ok(()));
    }

    #[test]
    fn tracked_playback_empty_tail_still_needs_native_fence() {
        let (mut bridge, driver, _) = bridge();
        driver.output(&[25; 480]).unwrap();
        assert!(tick(&mut bridge, 1).is_none());
        assert!(tick(&mut bridge, 2).is_none());
        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        assert!(tick(&mut bridge, 3).is_none());
        let marker = tick(&mut bridge, 4).unwrap();
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(bridge.confirm_consumed(marker, 4));
        assert_eq!(receipt.try_recv(), Ok(()));
    }

    #[test]
    fn tracked_playback_invalidates_fence_on_reset_interrupt_foreign_and_revocation() {
        for mode in 0..4 {
            let (mut bridge, driver, owner) = bridge();
            let (consumed, mut receipt) = oneshot::channel();
            driver.finish_turn_tracked(consumed).unwrap();
            assert!(tick(&mut bridge, 1).is_none());
            let marker = tick(&mut bridge, 2).unwrap();
            match mode {
                0 => {
                    bridge.reset();
                    assert!(!bridge.confirm_consumed(marker, 2));
                }
                1 => {
                    driver.interrupt();
                    assert!(!bridge.confirm_consumed(marker, 2));
                }
                2 => {
                    let (foreign, _foreign_driver, _foreign_owner) = self::bridge();
                    assert!(!foreign.confirm_consumed(marker, 2));
                }
                _ => {
                    owner.cancel();
                    assert!(!bridge.confirm_consumed(marker, 2));
                }
            }
            assert!(matches!(
                receipt.try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            ));
        }
    }

    #[test]
    fn tracked_playback_dropped_offer_before_native_enqueue_never_confirms() {
        for taken in [false, true] {
            let (mut bridge, driver, _) = bridge();
            driver.output(&[17; 480]).unwrap();
            let (consumed, mut receipt) = oneshot::channel();
            driver.finish_turn_tracked(consumed).unwrap();
            let first = bridge.playback_local(1);
            if taken {
                // This frame reached the native owner but the actual push
                // was skipped: no sequence, so do not mark enqueued.
                drop(bridge.take_current_tracked(first).unwrap());
            } else {
                drop(first);
            }
            assert!(tick(&mut bridge, 2).is_none());
            assert!(tick(&mut bridge, 3).is_none());
            let marker = tick(&mut bridge, 4).unwrap();
            assert!(!bridge.confirm_consumed(marker, 4));
            assert!(matches!(
                receipt.try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            ));
        }
    }

    #[test]
    fn tracked_playback_requires_actual_native_watermark_and_no_plain_turn_override() {
        let (mut bridge, driver, _) = bridge();
        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        assert!(driver.finish_turn().is_err());
        assert!(tick(&mut bridge, 1).is_none());
        let marker = tick(&mut bridge, 2).unwrap();
        assert!(!bridge.confirm_consumed(marker, 1)); // native has only consumed first half
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }

    #[test]
    fn tracked_playback_queue_clear_and_overlapping_fence_fail_closed() {
        let (mut bridge, driver, _) = bridge();
        driver.output(&[17; 480]).unwrap();
        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        let (extra, mut extra_receipt) = oneshot::channel();
        assert!(driver.finish_turn_tracked(extra).is_err());
        assert!(matches!(
            extra_receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        // Interrupt before the pending marker leaves the canonical queue.
        driver.interrupt();
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(tick(&mut bridge, 1).is_none());
    }

    #[test]
    fn tracked_playback_refuses_fence_after_dropped_half_and_legacy_does_not_ack() {
        let (mut bridge, driver, _) = bridge();
        driver.output(&[84; 480]).unwrap();
        assert!(tick(&mut bridge, 1).is_none());
        bridge.reset(); // actual outstanding second half was lost
        let (consumed, mut receipt) = oneshot::channel();
        assert!(driver.finish_turn_tracked(consumed).is_err());
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));

        let (mut bridge, driver, _) = self::bridge();
        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        let first = bridge.playback_local(1);
        assert!(bridge.take_current(first).is_none());
        let second = bridge.playback_local(2);
        assert!(bridge.take_current(second).is_none()); // drops rather than completing
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));

        let owner = CancellationToken::new();
        let (endpoint, driver) =
            crate::speech_to_speech::media::admitted_call_media("legacy", &owner).unwrap();
        let (consumed, mut receipt) = oneshot::channel();
        assert!(driver.finish_turn_tracked(consumed).is_err());
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(!endpoint.is_closed());

        let (endpoint, driver) = admitted_tracked_call_media("tracked", &owner).unwrap();
        driver.output(&[3; 480]).unwrap();
        let (consumed, mut receipt) = oneshot::channel();
        driver.finish_turn_tracked(consumed).unwrap();
        assert_eq!(endpoint.playback(), [0; 480]); // legacy raw dequeue denied
        assert!(endpoint.is_closed());
        drop(driver);
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }
}
