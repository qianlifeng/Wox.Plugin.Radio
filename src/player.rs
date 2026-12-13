use crate::directory::Station;
use crate::i18n::{RadioLocale, RadioMessage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Connecting,
    Playing,
    Paused,
    Error,
}

#[derive(Debug, Clone)]
pub struct PlaybackState {
    pub status: PlaybackStatus,
    pub station: Option<Station>,
    pub volume: i32,
    pub spectrum: Option<Vec<f64>>,
    pub error: Option<RadioMessage>,
    pub session_id: Option<String>,
    pub has_played: bool,
    pub playing_since_ms: i64,
    pub reconnect_attempts: u32,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Stopped,
            station: None,
            volume: 100,
            spectrum: None,
            error: None,
            session_id: None,
            has_played: false,
            playing_since_ms: 0,
            reconnect_attempts: 0,
        }
    }
}

pub fn station_subtitle(station: &Station, locale: &RadioLocale) -> String {
    let country = locale.country(&station.countrycode, &station.country);
    let genre = station
        .tags
        .split(',')
        .map(|tag| tag.trim())
        .find(|tag| {
            !tag.is_empty()
                && !tag.bytes().all(|b| b.is_ascii_digit())
                && !tag.eq_ignore_ascii_case(&country)
        })
        .map(|tag| locale.genre(tag));
    let bitrate = if station.bitrate > 0 {
        Some(format!("{} kbps", station.bitrate))
    } else {
        None
    };

    let mut parts = Vec::new();
    if !country.is_empty() {
        parts.push(country);
    }
    if let Some(g) = genre {
        if !g.is_empty() {
            parts.push(g);
        }
    }
    if let Some(b) = bitrate {
        parts.push(b);
    }
    parts.join(" · ")
}

pub fn station_details(state: &PlaybackState, locale: &RadioLocale) -> String {
    if state.status == PlaybackStatus::Connecting {
        return locale.t("connecting_stream");
    }
    if let Some(err) = &state.error {
        return locale.t_msg(err);
    }
    match &state.station {
        Some(station) => station_subtitle(station, locale),
        None => locale.t("choose_station"),
    }
}
