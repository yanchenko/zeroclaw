//! Exact native account voice subroute. The trusted host registers it once
//! through its existing account registration; no config factory can make it.

use super::{
    SpeechToSpeechChannel,
    media::{self, AdmittedCallMedia, MediaEndpoint, PlaybackMode},
};
use crate::telegram_account::{NativeCallLease, TelegramAccountChannel};
use anyhow::{Result, ensure};
use std::sync::Arc;
use zeroclaw_api::attribution::Attributable;

/// Cloneable handle to the one actor-owned broker. It cannot issue a media
/// pair from an alias alone; each accepted native lease is checked exactly
/// against its registered account actor before its one-use media claim.
#[derive(Clone)]
pub struct NativeVoiceRoute {
    actor: Arc<TelegramAccountChannel>,
    broker: Arc<SpeechToSpeechChannel>,
    route: Arc<()>,
    mode: PlaybackMode,
}

impl NativeVoiceRoute {
    pub(crate) fn new(
        actor: Arc<TelegramAccountChannel>,
        owner: String,
        mode: PlaybackMode,
    ) -> Result<Self> {
        let route = Arc::new(());
        let broker = Arc::new(SpeechToSpeechChannel::new_native_owned(
            actor.alias().to_owned(),
            owner,
            route.clone(),
        )?);
        Ok(Self {
            actor,
            broker,
            route,
            mode,
        })
    }

    /// Advisory readiness follows this exact dispatcher and actor lifetime.
    pub fn is_ready(&self) -> bool {
        !self.actor.native_transport_is_sealed() && self.broker.registered_media_ready()
    }

    /// The existing provider-neutral owned broker. A generic admitted media
    /// pair cannot attach: reserve checks the private registration marker.
    pub fn broker(&self) -> &Arc<SpeechToSpeechChannel> {
        &self.broker
    }

    /// Dedicated native owner thread only; no provider work before this.
    pub fn admit_media_now(
        &self,
        lease: &NativeCallLease,
    ) -> Result<(MediaEndpoint, AdmittedCallMedia)> {
        ensure!(self.is_ready(), "native voice dispatcher unavailable");
        self.actor.claim_native_voice_media_now(lease)?;
        let (endpoint, media) = media::admitted_native_call_media(
            self.actor.alias(),
            &lease.cancellation(),
            self.mode,
            self.route.clone(),
        )?;
        ensure!(!endpoint.is_closed(), "native voice media revoked");
        Ok((endpoint, media))
    }
}
