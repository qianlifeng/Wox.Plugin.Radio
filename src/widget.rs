use crate::directory::{find_station, now_ms, Station, StationFilter};
use crate::i18n::{radio_locale, RadioLocale};
use crate::player::{station_details, station_subtitle, PlaybackState, PlaybackStatus};
use crate::{change_station, lock_state, play_station, toggle_playback};
use wox_plugin::{
    Context, GetAudioStateOption, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, PluginResult,
    RunWidgetActionOption, RunWidgetActionResult, WidgetAction, WidgetClock, WidgetEmptyState,
    WidgetItem, WidgetMedia, WidgetSnapshot, WidgetTextSpan, WidgetTextTone, WoxApi,
};

pub const NOW_PLAYING_WIDGET_ID: &str = "now-playing";
pub const FAVORITES_WIDGET_ID: &str = "favorite-stations";

const APP_ICON: &str = "relative:images/radio.png";
const ACTION_PLAY_LAST: &str = "play-last";
const ACTION_NEXT: &str = "next";
const MAX_ITEMS: usize = 12;

fn is_active_status(status: PlaybackStatus) -> bool {
    matches!(status, PlaybackStatus::Playing | PlaybackStatus::Connecting)
}

fn station_cover(station: &Station) -> String {
    if station.favicon.starts_with("https://") {
        format!("url:{}", station.favicon)
    } else {
        APP_ICON.to_string()
    }
}

fn map_audio_state(raw: &str) -> Option<PlaybackStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "connecting" => Some(PlaybackStatus::Connecting),
        "playing" => Some(PlaybackStatus::Playing),
        "paused" => Some(PlaybackStatus::Paused),
        "stopped" | "ended" => Some(PlaybackStatus::Stopped),
        "error" => Some(PlaybackStatus::Error),
        _ => None,
    }
}

/// Syncs cached playback status with Wox's live audio manager so widget snapshots never lag behind
/// async stream state transitions or external pause/resume controls.
fn sync_live_playback(ctx: &Context, api: &WoxApi) -> (PlaybackState, i64) {
    let session_id = {
        let guard = lock_state();
        guard.playback.session_id.clone()
    };
    let mut elapsed_ms = 0_i64;
    if let Some(sid) = session_id {
        let res = api.get_audio_state(ctx, GetAudioStateOption::session(sid.clone()));
        if res.success {
            let mut guard = lock_state();
            if guard.playback.session_id.as_deref() == Some(sid.as_str()) {
                if !res.active {
                    guard.playback.session_id = None;
                    guard.playback.spectrum = None;
                    if guard.playback.status != PlaybackStatus::Error {
                        guard.playback.status = PlaybackStatus::Stopped;
                    }
                } else {
                    if let Some(status) = map_audio_state(&res.state.state) {
                        guard.playback.status = status;
                        if matches!(status, PlaybackStatus::Playing | PlaybackStatus::Connecting) {
                            guard.playback.error = None;
                        }
                    }
                    if res.state.position_seconds.is_finite() && res.state.position_seconds > 0.0 {
                        elapsed_ms = (res.state.position_seconds * 1000.0) as i64;
                    }
                }
            }
        }
    }
    let guard = lock_state();
    (guard.playback.clone(), elapsed_ms)
}

fn build_now_playing_card(
    playback: &PlaybackState,
    has_resume_candidate: bool,
    locale: &RadioLocale,
    observed_at_ms: i64,
    elapsed_ms: i64,
) -> WidgetSnapshot {
    let Some(station) = playback.station.as_ref() else {
        let mut actions = Vec::new();
        let media = if has_resume_candidate {
            actions.push(WidgetAction {
                id: ACTION_PLAY_LAST.into(),
                title: "i18n:widget_action_play".into(),
                ..Default::default()
            });
            Some(WidgetMedia {
                app_icon: Some(APP_ICON.into()),
                title: String::new(),
                play_pause_action_id: Some(ACTION_PLAY_LAST.into()),
                ..Default::default()
            })
        } else {
            None
        };
        return WidgetSnapshot {
            empty_state: Some(WidgetEmptyState {
                title: "i18n:widget_now_playing_empty".into(),
                subtitle: Some("i18n:widget_now_playing_empty_subtitle".into()),
                ..Default::default()
            }),
            media,
            card_action_ids: Some(vec![]),
            actions: (!actions.is_empty()).then_some(actions),
            ..Default::default()
        };
    };

    let active = is_active_status(playback.status);
    let (play_pause_id, play_pause_title) = if active {
        (
            format!("pause/{}", station.stationuuid),
            "i18n:widget_action_pause",
        )
    } else {
        (
            format!("play/{}", station.stationuuid),
            "i18n:widget_action_play",
        )
    };
    let details = station_details(playback, locale);

    WidgetSnapshot {
        media: Some(WidgetMedia {
            app_icon: Some(APP_ICON.into()),
            title: station.name.clone(),
            subtitle: (!details.is_empty()).then_some(details),
            cover: Some(station_cover(station)),
            position: Some(WidgetClock {
                elapsed_ms: elapsed_ms.max(0),
                observed_at_ms: Some(observed_at_ms.max(1)),
                running: Some(playback.status == PlaybackStatus::Playing),
                ..Default::default()
            }),
            play_pause_action_id: Some(play_pause_id.clone()),
            next_action_id: Some(ACTION_NEXT.into()),
            ..Default::default()
        }),
        card_action_ids: Some(vec![]),
        actions: Some(vec![
            WidgetAction {
                id: play_pause_id,
                title: play_pause_title.into(),
                ..Default::default()
            },
            WidgetAction {
                id: ACTION_NEXT.into(),
                title: "i18n:widget_action_next".into(),
                ..Default::default()
            },
        ]),
        ..Default::default()
    }
}

fn build_favorites_card(
    favorites: &[Station],
    playback: &PlaybackState,
    locale: &RadioLocale,
    play_label: &str,
    pause_label: &str,
) -> WidgetSnapshot {
    let mut items = Vec::new();
    let mut actions = Vec::new();
    let current_id = playback
        .station
        .as_ref()
        .map(|s| s.stationuuid.as_str())
        .unwrap_or("");

    for station in favorites.iter().take(MAX_ITEMS) {
        if station.stationuuid.is_empty() || station.name.is_empty() {
            continue;
        }
        let is_current = station.stationuuid == current_id;
        let is_active = is_current && is_active_status(playback.status);
        let (action_id, label_tpl, toolbar_title, english_verb) = if is_active {
            (
                format!("pause/{}", station.stationuuid),
                pause_label,
                "i18n:widget_action_pause",
                "Pause",
            )
        } else {
            (
                format!("play/{}", station.stationuuid),
                play_label,
                "i18n:widget_action_play",
                "Play",
            )
        };
        let subtitle = station_subtitle(station, locale);
        let accessories = if is_current && playback.status == PlaybackStatus::Playing {
            Some(vec![WidgetTextSpan {
                text: "i18n:widget_playing".into(),
                tone: Some(WidgetTextTone::Positive),
                ..Default::default()
            }])
        } else if is_current && playback.status == PlaybackStatus::Connecting {
            Some(vec![WidgetTextSpan {
                text: "i18n:widget_connecting".into(),
                ..Default::default()
            }])
        } else {
            None
        };

        items.push(WidgetItem {
            id: station.stationuuid.clone(),
            title: station.name.clone(),
            subtitle: (!subtitle.is_empty()).then_some(subtitle),
            accessories,
            icon: Some(station_cover(station)),
            action_id: Some(action_id.clone()),
            ..Default::default()
        });
        actions.push(WidgetAction {
            id: action_id,
            title: label_tpl.replace("{title}", &station.name),
            toolbar_title: Some(toolbar_title.into()),
            search_aliases: Some(vec![format!("{english_verb} {}", station.name)]),
        });
    }

    WidgetSnapshot {
        items: Some(items),
        actions: Some(actions),
        card_action_ids: Some(vec![]),
        empty_state: Some(WidgetEmptyState {
            title: "i18n:widget_favorites_empty".into(),
            subtitle: Some("i18n:widget_favorites_empty_subtitle".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn translate_or(ctx: &Context, api: &WoxApi, key: &str, fallback: &str) -> String {
    let val = api.get_translation(ctx, key);
    if val.is_empty() || val == key {
        fallback.to_string()
    } else {
        val
    }
}

pub(crate) fn snapshots(
    ctx: &Context,
    api: &WoxApi,
    option: GetWidgetSnapshotsOption,
) -> PluginResult<GetWidgetSnapshotsResult> {
    let locale_tag = api.get_translation(ctx, "radio_locale");
    let locale = radio_locale(&locale_tag);
    let (playback, elapsed_ms) = sync_live_playback(ctx, api);
    let (favorites, has_resume_candidate) = {
        let guard = lock_state();
        let has_candidate =
            !guard.recent.is_empty() || !guard.favorites.is_empty() || guard.catalog_count > 0;
        (guard.favorites.clone(), has_candidate)
    };

    let now_card = option
        .instances
        .iter()
        .any(|r| r.widget_id == NOW_PLAYING_WIDGET_ID)
        .then(|| {
            build_now_playing_card(
                &playback,
                has_resume_candidate,
                locale,
                now_ms(),
                elapsed_ms,
            )
        });

    let fav_card = option
        .instances
        .iter()
        .any(|r| r.widget_id == FAVORITES_WIDGET_ID)
        .then(|| {
            let play_label = translate_or(ctx, api, "widget_action_play_station", "Play {title}");
            let pause_label =
                translate_or(ctx, api, "widget_action_pause_station", "Pause {title}");
            build_favorites_card(&favorites, &playback, locale, &play_label, &pause_label)
        });

    let mut snapshots = Vec::new();
    for req in option.instances {
        let base = match req.widget_id.as_str() {
            NOW_PLAYING_WIDGET_ID => now_card.as_ref(),
            FAVORITES_WIDGET_ID => fav_card.as_ref(),
            _ => None,
        };
        if let Some(card) = base {
            snapshots.push(WidgetSnapshot {
                instance_id: req.instance_id,
                ..card.clone()
            });
        }
    }
    Ok(GetWidgetSnapshotsResult { snapshots })
}

fn resolve_station(ctx: &Context, api: &WoxApi, uuid: &str) -> Option<Station> {
    let from_state = {
        let guard = lock_state();
        guard
            .playback
            .station
            .iter()
            .chain(guard.favorites.iter())
            .chain(guard.recent.iter())
            .find(|s| s.stationuuid == uuid)
            .cloned()
    };
    from_state.or_else(|| find_station(ctx, api, uuid))
}

pub(crate) fn widget_action(
    ctx: &Context,
    api: &WoxApi,
    option: RunWidgetActionOption,
) -> PluginResult<RunWidgetActionResult> {
    if option.widget_id != NOW_PLAYING_WIDGET_ID && option.widget_id != FAVORITES_WIDGET_ID {
        return Ok(RunWidgetActionResult { success: false });
    }

    if option.action_id == ACTION_NEXT && option.widget_id == NOW_PLAYING_WIDGET_ID {
        let locale_tag = api.get_translation(ctx, "radio_locale");
        let locale = radio_locale(&locale_tag);
        change_station(ctx, api, &StationFilter::default(), false, locale);
        return Ok(RunWidgetActionResult { success: true });
    }

    if option.action_id == ACTION_PLAY_LAST && option.widget_id == NOW_PLAYING_WIDGET_ID {
        let candidate = {
            let guard = lock_state();
            guard
                .recent
                .first()
                .or_else(|| guard.favorites.first())
                .cloned()
        };
        if let Some(station) = candidate {
            play_station(ctx, api, station);
            return Ok(RunWidgetActionResult { success: true });
        }
        let locale_tag = api.get_translation(ctx, "radio_locale");
        let locale = radio_locale(&locale_tag);
        change_station(ctx, api, &StationFilter::default(), false, locale);
        return Ok(RunWidgetActionResult { success: true });
    }

    if let Some(uuid) = option.action_id.strip_prefix("pause/") {
        let matches_active = {
            let guard = lock_state();
            guard
                .playback
                .station
                .as_ref()
                .is_some_and(|s| s.stationuuid == uuid)
                && guard.playback.session_id.is_some()
                && is_active_status(guard.playback.status)
        };
        if matches_active {
            toggle_playback(ctx, api);
            return Ok(RunWidgetActionResult { success: true });
        }
        return Ok(RunWidgetActionResult { success: false });
    }

    if let Some(uuid) = option.action_id.strip_prefix("play/") {
        let can_resume = {
            let guard = lock_state();
            guard
                .playback
                .station
                .as_ref()
                .is_some_and(|s| s.stationuuid == uuid)
                && guard.playback.session_id.is_some()
                && guard.playback.status == PlaybackStatus::Paused
        };
        if can_resume {
            toggle_playback(ctx, api);
            return Ok(RunWidgetActionResult { success: true });
        }
        if let Some(station) = resolve_station(ctx, api, uuid) {
            play_station(ctx, api, station);
            return Ok(RunWidgetActionResult { success: true });
        }
        return Ok(RunWidgetActionResult { success: false });
    }

    Ok(RunWidgetActionResult { success: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::english;

    fn sample_station(id: &str, name: &str) -> Station {
        Station {
            stationuuid: id.into(),
            name: name.into(),
            url_resolved: format!("https://stream.example.com/{id}"),
            favicon: format!("https://img.example.com/{id}.png"),
            country: "Japan".into(),
            countrycode: "JP".into(),
            tags: "jazz,lofi".into(),
            bitrate: 128,
            ..Default::default()
        }
    }

    #[test]
    fn now_playing_card_exposes_play_pause_and_next() {
        let st = sample_station("s1", "Jazz FM");
        let playback = PlaybackState {
            status: PlaybackStatus::Playing,
            station: Some(st),
            ..Default::default()
        };
        let card = build_now_playing_card(&playback, true, english(), 1_700_000_000_000, 6_000);
        let media = card.media.as_ref().unwrap();
        assert_eq!(media.title, "Jazz FM");
        assert_eq!(media.play_pause_action_id.as_deref(), Some("pause/s1"));
        assert_eq!(media.next_action_id.as_deref(), Some(ACTION_NEXT));
        assert_eq!(media.position.as_ref().unwrap().running, Some(true));
        assert_eq!(media.position.as_ref().unwrap().elapsed_ms, 6_000);
        let actions = card.actions.as_ref().unwrap();
        assert!(actions.iter().any(|a| a.id == "pause/s1"));
        assert!(actions.iter().any(|a| a.id == ACTION_NEXT));
    }

    #[test]
    fn favorites_card_marks_active_station_and_caps_items() {
        let stations: Vec<Station> = (0..15)
            .map(|i| sample_station(&format!("s{i}"), &format!("Station {i}")))
            .collect();
        let playback = PlaybackState {
            status: PlaybackStatus::Playing,
            station: Some(stations[0].clone()),
            ..Default::default()
        };
        let card = build_favorites_card(
            &stations,
            &playback,
            english(),
            "Play {title}",
            "Pause {title}",
        );
        let items = card.items.unwrap();
        let actions = card.actions.unwrap();
        assert_eq!(items.len(), MAX_ITEMS);
        assert_eq!(items[0].action_id.as_deref(), Some("pause/s0"));
        assert_eq!(
            items[0].accessories.as_ref().unwrap()[0].text,
            "i18n:widget_playing"
        );
        assert_eq!(items[1].action_id.as_deref(), Some("play/s1"));
        for item in &items {
            assert!(actions
                .iter()
                .any(|a| Some(&a.id) == item.action_id.as_ref()));
        }
    }
}
