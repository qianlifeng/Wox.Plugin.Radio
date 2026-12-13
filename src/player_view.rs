use crate::i18n::{english, RadioLocale};
use crate::player::{station_details, PlaybackState, PlaybackStatus};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use wox_plugin::{
    Context, UpdatePluginPreviewDataOption, UpdatePluginPreviewOption, WoxApi, WoxPreview,
};

const DOT_SIZE: f64 = 2.4;
const IDLE_LEVEL: f64 = 0.15;
pub const WAVE_COLUMN_COUNT: usize = 49;
pub const WAVE_ROW_COUNT: usize = 32;

static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_document_id() -> String {
    let id = NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed);
    format!("radio-player-{id}")
}

#[derive(Debug, Clone, Default)]
pub struct SessionPlayerView {
    pub document_id: String,
    pub visible: bool,
    pub sent_chrome: Option<String>,
    pub sent_radii: Option<Vec<f64>>,
}

impl SessionPlayerView {
    pub fn new() -> Self {
        Self {
            document_id: next_document_id(),
            ..Default::default()
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.sent_chrome = None;
        self.sent_radii = None;
    }
}

fn dot_diameter(level: f64, from_bottom: usize) -> f64 {
    let coverage = (level * (WAVE_ROW_COUNT as f64) - (from_bottom as f64)).clamp(0.0, 1.0);
    (10.0 * DOT_SIZE * coverage.sqrt()).round() / 10.0
}

pub fn wave_levels(spectrum: Option<&[f64]>, connecting: bool) -> Vec<f64> {
    let mut levels = Vec::with_capacity(WAVE_COLUMN_COUNT);
    for index in 0..WAVE_COLUMN_COUNT {
        let position = (index as f64) / ((WAVE_COLUMN_COUNT - 1) as f64);
        let level = if let Some(bands) = spectrum.filter(|s| !s.is_empty()) {
            if bands.len() == 1 {
                bands[0].clamp(0.0, 1.0)
            } else {
                let band = position * ((bands.len() - 1) as f64);
                let low = band.floor() as usize;
                let high = (low + 1).min(bands.len() - 1);
                let fraction = band - (low as f64);
                let blend = fraction * fraction * (3.0 - 2.0 * fraction);
                (bands[low] + (bands[high] - bands[low]) * blend).clamp(0.0, 1.0)
            }
        } else if connecting {
            let phase = position * 1.5 - 0.25;
            0.34 + 0.14 * (2.0 * std::f64::consts::PI * phase).cos()
        } else {
            IDLE_LEVEL
        };
        levels.push(level);
    }
    levels
}

pub fn signal_radii(levels: &[f64]) -> Vec<f64> {
    let mut radii = Vec::with_capacity(WAVE_COLUMN_COUNT * WAVE_ROW_COUNT + 2);
    for row in 0..WAVE_ROW_COUNT {
        let from_bottom = WAVE_ROW_COUNT - 1 - row;
        for &level in levels {
            radii.push(dot_diameter(level, from_bottom) / 2.0);
        }
    }
    // Invisible domain anchor points keep chart bounds fixed when all dots are zero.
    radii.push(0.0);
    radii.push(0.0);
    radii
}

fn chart_points() -> Vec<Value> {
    let mut points = Vec::with_capacity(WAVE_COLUMN_COUNT * WAVE_ROW_COUNT + 2);
    for row in 0..WAVE_ROW_COUNT {
        let y = (WAVE_ROW_COUNT as f64) - 0.5 - (row as f64);
        for col in 0..WAVE_COLUMN_COUNT {
            points.push(json!({ "x": col, "y": y }));
        }
    }
    points.push(json!({ "x": 0, "y": 0 }));
    points.push(json!({ "x": WAVE_COLUMN_COUNT - 1, "y": WAVE_ROW_COUNT }));
    points
}

fn chart_colors() -> Vec<Value> {
    let mut colors = Vec::with_capacity(WAVE_COLUMN_COUNT * WAVE_ROW_COUNT + 2);
    for row in 0..WAVE_ROW_COUNT {
        let opacity =
            0.015 + (0.485 * ((WAVE_ROW_COUNT - 1 - row) as f64)) / ((WAVE_ROW_COUNT - 1) as f64);
        let alpha = (255.0 * opacity).round() as u8;
        let light = format!("#000000{alpha:02x}");
        let dark = format!("#ffffff{alpha:02x}");
        for _ in 0..WAVE_COLUMN_COUNT {
            colors.push(json!({ "light": light, "dark": dark }));
        }
    }
    colors.push(json!("#00000000"));
    colors.push(json!("#00000000"));
    colors
}

fn signal_chart(radii: &[f64]) -> Value {
    json!({
        "type": "scatter-chart",
        "key": "signal",
        "props": {
            "style": { "flex": 1 },
            "chart": {
                "hover": false,
                "pointRadius": DOT_SIZE / 2.0,
                "plotPadding": 0,
                "colors": chart_colors()
            },
            "points": chart_points(),
            "pointRadii": radii
        }
    })
}

fn transport_button(key: &str, label: String, icon: &str, active: bool, disabled: bool) -> Value {
    let size = if key == "toggle" { 42 } else { 32 };
    let highlight = json!({ "light": "$accent", "dark": "$focus" });
    let mut style = json!({
        "width": size,
        "height": size,
        "borderRadius": size / 2,
        "color": if key == "toggle" {
            json!("$accentText")
        } else if active {
            highlight
        } else {
            json!("$text")
        }
    });
    if key == "toggle" {
        style["backgroundColor"] = json!("$accent");
    }
    json!({
        "type": "icon-button",
        "key": key,
        "props": {
            "label": label,
            "icon": icon,
            "iconColorMode": "tint",
            "disabled": disabled,
            "onPress": { "$handler": key },
            "style": style,
            "hoverStyle": { "backgroundColor": if key == "toggle" { "$accent" } else { "$hover" } },
            "pressedStyle": { "backgroundColor": "$selected", "color": "$selectedText" },
            "disabledStyle": { "color": "$disabled", "backgroundColor": "$hover" }
        }
    })
}

pub fn player_document(
    state: &PlaybackState,
    favorite: bool,
    locale: &RadioLocale,
    signal: Value,
) -> String {
    let playing = state.status == PlaybackStatus::Playing;
    let paused = state.status == PlaybackStatus::Paused;
    let tuning = state.status == PlaybackStatus::Connecting;
    let status_key = match state.status {
        PlaybackStatus::Stopped => "player_ready",
        PlaybackStatus::Connecting => "player_tuning",
        PlaybackStatus::Playing => "player_on_air",
        PlaybackStatus::Paused => "player_paused",
        PlaybackStatus::Error => "player_unavailable",
    };
    let highlight = json!({ "light": "$accent", "dark": "$focus" });
    let status_color = if state.status == PlaybackStatus::Error {
        json!("$error")
    } else if playing || tuning {
        highlight
    } else {
        json!("$textSecondary")
    };
    let name = state
        .station
        .as_ref()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| locale.t("radio_name"));
    let font_size = if name.chars().count() > 27 { 27 } else { 32 };
    let station_key = format!(
        "station:{}",
        state
            .station
            .as_ref()
            .map(|s| s.stationuuid.as_str())
            .unwrap_or("idle")
    );
    let mut pilot_props = json!({
        "style": { "width": 6, "height": 6, "borderRadius": 3, "backgroundColor": status_color }
    });
    if tuning {
        pilot_props["animation"] = json!({ "type": "pulse", "duration": 900 });
    }

    let toggle_label = locale.t(if playing {
        "pause"
    } else if paused {
        "resume"
    } else {
        "play"
    });
    let toggle_icon = if playing {
        "action.pause"
    } else {
        "control.play-arrow"
    };
    let fav_label = locale.t(if favorite {
        "remove_favorite"
    } else {
        "add_favorite"
    });
    let fav_icon = if favorite {
        "control.star-filled"
    } else {
        "action.star"
    };

    json!({
        "version": 1,
        "root": {
            "type": "column",
            "props": {
                "style": {
                    "padding": { "horizontal": 18, "vertical": 16 },
                    "gap": 14,
                    "alignItems": "stretch",
                    "backgroundColor": "$surface",
                    "borderRadius": "$radiusMd"
                }
            },
            "children": [
                {
                    "type": "column",
                    "key": station_key,
                    "props": {
                        "enter": { "type": "slideUp", "duration": 220 },
                        "style": { "gap": 6, "alignItems": "stretch", "padding": { "top": 8 } }
                    },
                    "children": [
                        {
                            "type": "text",
                            "props": {
                                "text": name,
                                "style": {
                                    "fontSize": font_size,
                                    "fontWeight": "semibold",
                                    "color": "$text",
                                    "maxLines": 2
                                }
                            }
                        },
                        {
                            "type": "row",
                            "key": "station-details",
                            "props": { "style": { "gap": 8, "alignItems": "center" } },
                            "children": [
                                {
                                    "type": "text",
                                    "props": {
                                        "text": station_details(state, locale),
                                        "style": {
                                            "flex": 1,
                                            "color": if state.error.is_some() { "$error" } else { "$textSecondary" },
                                            "fontSize": "$fontMd",
                                            "maxLines": 2
                                        }
                                    }
                                },
                                {
                                    "type": "view",
                                    "key": "pilot",
                                    "props": pilot_props
                                },
                                {
                                    "type": "text",
                                    "props": {
                                        "text": locale.t(status_key),
                                        "style": {
                                            "color": "$textSecondary",
                                            "fontFamily": "monospace",
                                            "fontSize": 10,
                                            "fontWeight": "semibold",
                                            "maxLines": 1
                                        }
                                    }
                                }
                            ]
                        }
                    ]
                },
                signal,
                {
                    "type": "row",
                    "key": "controls",
                    "props": { "style": { "gap": 8, "alignItems": "center" } },
                    "children": [
                        transport_button("toggle", toggle_label, toggle_icon, true, !playing && !paused),
                        transport_button("next", locale.t("next_station"), "action.skip-next", false, false),
                        transport_button("favorite", fav_label, fav_icon, favorite, state.station.is_none()),
                        { "type": "view", "props": { "style": { "width": 1, "height": 24, "backgroundColor": "$border" } } },
                        { "type": "image", "props": { "icon": "action.volume", "iconColorMode": "tint", "style": { "width": 15, "height": 15, "color": "$textSecondary" } } },
                        {
                            "type": "slider",
                            "key": "volume",
                            "props": {
                                "name": "volume",
                                "label": locale.t("volume"),
                                "min": 0,
                                "max": 100,
                                "step": 1,
                                "value": state.volume,
                                "onChange": { "$handler": "volume" },
                                "style": { "flex": 1 }
                            }
                        },
                        {
                            "type": "text",
                            "props": {
                                "text": locale.percent(state.volume),
                                "style": {
                                    "color": "$textSecondary",
                                    "fontFamily": "monospace",
                                    "fontSize": 11,
                                    "fontWeight": "semibold",
                                    "maxLines": 1
                                }
                            }
                        }
                    ]
                }
            ]
        }
    })
    .to_string()
}

pub fn build_initial_preview_data(
    state: &PlaybackState,
    favorite: bool,
    locale: &RadioLocale,
) -> String {
    let spectrum = if state.status == PlaybackStatus::Playing {
        state.spectrum.as_deref()
    } else {
        None
    };
    let levels = wave_levels(spectrum, state.status == PlaybackStatus::Connecting);
    let radii = signal_radii(&levels);
    player_document(state, favorite, locale, signal_chart(&radii))
}

pub enum PreviewUpdate {
    Full {
        preview: WoxPreview,
        chrome: String,
        radii: Vec<f64>,
    },
    RadiiOnly {
        document_id: String,
        radii: Vec<f64>,
    },
}

pub fn compute_preview_update(
    view: &SessionPlayerView,
    state: &PlaybackState,
    favorite: bool,
    locale: Option<&'static RadioLocale>,
) -> Option<PreviewUpdate> {
    if !view.visible {
        return None;
    }
    let locale = locale.unwrap_or_else(english);
    let spectrum = if state.status == PlaybackStatus::Playing {
        state.spectrum.as_deref()
    } else {
        None
    };
    let levels = wave_levels(spectrum, state.status == PlaybackStatus::Connecting);
    let radii = signal_radii(&levels);
    let next_chrome = player_document(state, favorite, locale, json!({ "type": "spacer" }));

    if view.sent_chrome.as_deref() == Some(next_chrome.as_str()) {
        if view.sent_radii.as_ref() == Some(&radii) {
            return None;
        }
        return Some(PreviewUpdate::RadiiOnly {
            document_id: view.document_id.clone(),
            radii,
        });
    }

    let full_doc = player_document(state, favorite, locale, signal_chart(&radii));
    Some(PreviewUpdate::Full {
        preview: WoxPreview::wox_view(view.document_id.clone(), full_doc),
        chrome: next_chrome,
        radii,
    })
}

pub fn send_preview_update(ctx: &Context, api: &WoxApi, update: PreviewUpdate) -> bool {
    match update {
        PreviewUpdate::Full { preview, .. } => {
            api.update_plugin_preview(ctx, UpdatePluginPreviewOption::new(preview))
                .success
        }
        PreviewUpdate::RadiiOnly { document_id, radii } => {
            api.update_plugin_preview_data(
                ctx,
                UpdatePluginPreviewDataOption::new(
                    document_id,
                    "signal",
                    json!({ "pointRadii": radii }),
                ),
            )
            .success
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_radii_has_expected_length_and_anchor_zeros() {
        let levels = wave_levels(Some(&[0.2, 0.5, 0.8, 0.6, 0.4, 0.3, 0.2, 0.1]), false);
        assert_eq!(levels.len(), WAVE_COLUMN_COUNT);
        let radii = signal_radii(&levels);
        assert_eq!(radii.len(), WAVE_COLUMN_COUNT * WAVE_ROW_COUNT + 2);
        assert_eq!(radii[radii.len() - 1], 0.0);
        assert_eq!(radii[radii.len() - 2], 0.0);
    }

    #[test]
    fn player_document_renders_valid_woxview_json() {
        let state = PlaybackState::default();
        let doc = build_initial_preview_data(&state, false, english());
        let val: Value = serde_json::from_str(&doc).unwrap();
        assert_eq!(val["version"], 1);
        assert_eq!(val["root"]["children"][1]["type"], "scatter-chart");
        assert_eq!(val["root"]["children"][1]["key"], "signal");
    }
}
