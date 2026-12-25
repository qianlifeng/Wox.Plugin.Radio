pub mod directory;
pub mod i18n;
pub mod player;
pub mod player_view;
mod widget;

use crate::directory::{
    choose_station, choose_station_from_db, find_station, find_station_result,
    load_meta_and_categories, matches_filter, matches_saved_station, now_ms, pseudo_random_usize,
    query_stations, sync_page, sync_quick, Categories, DirectoryCategory, PageSyncOutcome, Station,
    StationFilter, REFRESH_INTERVAL_MS, RETRY_INTERVAL_MS,
};
use crate::i18n::{chinese, english, radio_locale, RadioLocale, RadioMessage};
use crate::player::{station_subtitle, PlaybackState, PlaybackStatus};
use crate::player_view::{
    build_initial_preview_data, compute_preview_update, send_preview_update, PreviewUpdate,
    SessionPlayerView,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use wox_plugin::{
    export_wox_plugin, AudioControlAction, AudioControlCommand, AudioEvent, AudioEventType,
    AudioMetadata, Context, ContextData, ControlAudioOption, CreateAlarmOption,
    GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, InitParams, ListNetworkPermissionsOption,
    LogLevel, NetworkPermissionRequestOption, PlainQuery, PlayAudioOption, PluginAlarm,
    PluginResult, Query, QueryLayout, QueryRefinement, QueryRefinementOption, QueryResponse,
    QueryResult, QueryResultRestore, QueryResultTail, RefreshQueryParam, RestoreQueryResultRequest,
    RunWidgetActionOption, RunWidgetActionResult, SetSettingOption, ShowToastMsgOption,
    UpdatableResult, WoxApi, WoxImage, WoxPlugin, WoxPreview, WoxViewPreviewEvent,
};

const ICON_RADIO: &str = "images/radio.png";
const MAX_STREAM_RECONNECT_ATTEMPTS: u32 = 3;
const STABLE_PLAYBACK_RESET_MS: i64 = 15_000;
const ICON_NEXT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M5 7v10l11-5zM19 6v12"/></svg>"#;
const ICON_PLAY_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M8 5v14l11-7z"/></svg>"#;
const ICON_FILTER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18M6 12h12M10 18h4"/></svg>"#;
const ICON_RANDOM_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h2c6 0 7 12 13 12h3m-3-3 3 3-3 3M3 18h2c2 0 3-1 4-2.5M15 7c1-1 2-1 3-1h3m-3-3 3 3-3 3"/></svg>"#;
const ICON_ADD_FAV_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m12 3 2.6 5.4 6 .9-4.3 4.2 1 5.9L12 16.8 6.7 19.4l1-5.9L3.4 9.3l6-.9z"/></svg>"#;
const ICON_REMOVE_FAV_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m12 3 2.6 5.4 6 .9-4.3 4.2 1 5.9L12 16.8 6.7 19.4l1-5.9L3.4 9.3l6-.9z"/><path d="M5 5l14 14"/></svg>"#;

#[derive(Debug, Clone, Copy)]
enum FilterKind {
    Genre,
    Country,
    Language,
}

impl FilterKind {
    fn id(self) -> &'static str {
        match self {
            Self::Genre => "genre",
            Self::Country => "country",
            Self::Language => "language",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Genre => "g",
            Self::Country => "r",
            Self::Language => "l",
        }
    }

    fn label(self, locale: &RadioLocale, value: &str, fallback: &str) -> String {
        match self {
            Self::Genre => locale.genre(value),
            Self::Country => locale.country(value, fallback),
            Self::Language => locale.language(value),
        }
    }

    fn filter_value(self, filter: &StationFilter) -> Option<&str> {
        match self {
            Self::Genre => filter.genre.as_deref(),
            Self::Country => filter.country.as_deref(),
            Self::Language => filter.language.as_deref(),
        }
    }
}

const FILTER_GROUPS: [FilterKind; 3] =
    [FilterKind::Genre, FilterKind::Country, FilterKind::Language];

#[derive(Debug, Clone)]
struct SessionState {
    filter: StationFilter,
    locale: &'static RadioLocale,
    view: SessionPlayerView,
    result_ctx: Option<Context>,
    result_ids: HashSet<String>,
    marked_station_id: String,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            filter: StationFilter::default(),
            locale: english(),
            view: SessionPlayerView::new(),
            result_ctx: None,
            result_ids: HashSet::new(),
            marked_station_id: String::new(),
        }
    }
}

#[derive(Default)]
struct RadioState {
    is_macos: bool,
    playback: PlaybackState,
    favorites: Vec<Station>,
    recent: Vec<Station>,
    categories: Categories,
    catalog_count: i64,
    catalog_unavailable: bool,
    sync_scheduled: bool,
    sessions: HashMap<String, SessionState>,
    last_session_key: String,
}

static STATE: OnceLock<Mutex<RadioState>> = OnceLock::new();

fn lock_state() -> std::sync::MutexGuard<'static, RadioState> {
    STATE
        .get_or_init(|| Mutex::new(RadioState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn parse_saved_stations(raw: &str, max_len: usize) -> Vec<Station> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let Ok(mut list) = serde_json::from_str::<Vec<Station>>(raw) else {
        return Vec::new();
    };
    list.retain(|s| !s.stationuuid.is_empty() && !s.url_resolved.is_empty());
    list.truncate(max_len);
    list
}

fn is_favorite_in(favorites: &[Station], uuid: &str) -> bool {
    favorites.iter().any(|s| s.stationuuid == uuid)
}

fn playing_tail(playback: &PlaybackState, locale: &RadioLocale) -> Vec<QueryResultTail> {
    let key = match playback.status {
        PlaybackStatus::Playing => "tail_playing",
        PlaybackStatus::Paused => "tail_paused",
        PlaybackStatus::Connecting => "tail_connecting",
        PlaybackStatus::Error => "tail_unavailable",
        PlaybackStatus::Stopped => return Vec::new(),
    };
    vec![QueryResultTail::text(locale.t(key))]
}

fn radio_icon() -> WoxImage {
    WoxImage::relative_path(ICON_RADIO)
}

fn build_refinement_options(
    group: FilterKind,
    items: &[DirectoryCategory],
    locale: &RadioLocale,
) -> Vec<QueryRefinementOption> {
    let mut opts = Vec::with_capacity(items.len() + 1);
    opts.push(QueryRefinementOption::new("all", locale.t("all")));
    let en = english();
    let zh = chinese();

    for item in items {
        let value = match group {
            FilterKind::Country => item.iso_3166_1.as_deref().unwrap_or(&item.name),
            _ => &item.name,
        };
        if value.is_empty() || value == "all" {
            continue;
        }
        let title = group.label(locale, value, &item.name);
        let mut keywords = Vec::new();
        for candidate in [
            item.name.clone(),
            group.label(en, value, &item.name),
            group.label(zh, value, &item.name),
        ] {
            if !candidate.is_empty() && candidate != title && !keywords.contains(&candidate) {
                keywords.push(candidate);
            }
        }
        opts.push(
            QueryRefinementOption::new(value, title)
                .with_keywords(keywords)
                .with_count(item.stationcount),
        );
    }
    opts
}

fn build_refinements(
    categories: &Categories,
    filter: &StationFilter,
    query: &Query,
    locale: &RadioLocale,
    is_macos: bool,
) -> Vec<QueryRefinement> {
    let modifier = if is_macos { "cmd" } else { "ctrl" };
    FILTER_GROUPS
        .iter()
        .map(|&group| {
            let items = match group {
                FilterKind::Genre => &categories.tags,
                FilterKind::Country => &categories.countries,
                FilterKind::Language => &categories.languages,
            };
            let initial = if query.refinements.contains_key(group.id()) {
                "all"
            } else {
                group.filter_value(filter).unwrap_or("all")
            };
            QueryRefinement::single_select(
                group.id(),
                locale.t(group.id()),
                build_refinement_options(group, items, locale),
            )
            .with_hotkey(format!("{modifier}+{}", group.key()))
            .with_default_value(vec![initial.to_string()])
        })
        .collect()
}

struct CategoryMatch {
    group: FilterKind,
    value: String,
    title: String,
    count: i64,
    score: i64,
}

fn filter_matches(
    categories: &Categories,
    group: FilterKind,
    term: &str,
    limit: usize,
    locale: &RadioLocale,
) -> Vec<CategoryMatch> {
    let items = match group {
        FilterKind::Genre => &categories.tags,
        FilterKind::Country => &categories.countries,
        FilterKind::Language => &categories.languages,
    };
    let en = english();
    let zh = chinese();

    let mut matched = Vec::new();
    for item in items {
        let value = match group {
            FilterKind::Country => item.iso_3166_1.as_deref().unwrap_or(&item.name),
            _ => &item.name,
        };
        if value.is_empty() {
            continue;
        }
        let title = group.label(locale, value, &item.name);
        let labels = [
            value.to_ascii_lowercase(),
            title.to_ascii_lowercase(),
            item.name.to_ascii_lowercase(),
            group.label(en, value, &item.name).to_ascii_lowercase(),
            group.label(zh, value, &item.name).to_ascii_lowercase(),
        ];
        let score = if labels.iter().any(|l| l == term) {
            3
        } else if labels.iter().any(|l| l.starts_with(term)) {
            2
        } else if labels.iter().any(|l| l.contains(term)) {
            1
        } else {
            -1
        };
        if score >= 0 {
            matched.push(CategoryMatch {
                group,
                value: value.to_string(),
                title,
                count: item.stationcount,
                score,
            });
        }
    }
    matched.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| b.count.cmp(&a.count)));
    matched.truncate(limit);
    matched
}

fn build_category_results(
    ctx: &Context,
    api: &WoxApi,
    categories: &Categories,
    search: &str,
    filter: &StationFilter,
    station_query: &str,
    locale: &RadioLocale,
) -> Vec<QueryResult> {
    let term = search.trim().to_ascii_lowercase();
    if term.chars().count() < 2 {
        return Vec::new();
    }
    let mut all = Vec::new();
    for group in FILTER_GROUPS {
        all.extend(filter_matches(categories, group, &term, 3, locale));
    }
    all.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| b.count.cmp(&a.count)));
    all.truncate(3);

    all.into_iter()
        .enumerate()
        .map(|(index, m)| {
            let mut next_filter = filter.clone();
            match m.group {
                FilterKind::Genre => next_filter.genre = Some(m.value.clone()),
                FilterKind::Country => next_filter.country = Some(m.value.clone()),
                FilterKind::Language => next_filter.language = Some(m.value.clone()),
            }
            let subtitle_count =
                locale.t_msg(&RadioMessage::key("station_count").with("count", m.count));
            let is_selected = m.group.filter_value(filter) == Some(m.value.as_str());
            let subtitle = if is_selected {
                format!("{subtitle_count} · {}", locale.t("selected"))
            } else {
                subtitle_count
            };
            let title = locale.t_msg(
                &RadioMessage::key("category_title")
                    .with("type", locale.t(m.group.id()))
                    .with("name", m.title),
            );
            let query_text = station_query.to_string();
            let action = api
                .action(ctx, locale.t("apply_filter"), move |act_ctx, act_api, _| {
                    let mut context_data = ContextData::new();
                    context_data.insert(
                        "radio_genre".to_string(),
                        next_filter.genre.clone().unwrap_or_default(),
                    );
                    context_data.insert(
                        "radio_country".to_string(),
                        next_filter.country.clone().unwrap_or_default(),
                    );
                    context_data.insert(
                        "radio_language".to_string(),
                        next_filter.language.clone().unwrap_or_default(),
                    );
                    act_api.change_query(
                        act_ctx,
                        PlainQuery::input(query_text.clone()).with_context_data(context_data),
                    );
                })
                .with_icon(WoxImage::svg(ICON_FILTER_SVG))
                .with_prevent_hide(true);

            QueryResult::new(title)
                .with_id(format!("category:{}:{}", m.group.id(), m.value))
                .with_subtitle(subtitle)
                .with_icon(radio_icon())
                .with_group(locale.t("browse_categories"), 80)
                .with_score(100 - (index as i64))
                .with_actions(vec![action])
        })
        .collect()
}

fn station_result(
    ctx: &Context,
    api: &WoxApi,
    station: &Station,
    locale: &RadioLocale,
    group: String,
    group_score: i64,
    playback: &PlaybackState,
    favorites: &[Station],
    session_key: &str,
) -> QueryResult {
    let id = format!("station:{}", station.stationuuid);
    let saved = is_favorite_in(favorites, &station.stationuuid);
    let icon = if station.favicon.starts_with("https://") {
        WoxImage::url(&station.favicon)
    } else {
        radio_icon()
    };
    let tails = if playback.station.as_ref().map(|s| s.stationuuid.as_str())
        == Some(station.stationuuid.as_str())
    {
        playing_tail(playback, locale)
    } else {
        Vec::new()
    };

    let play_station_val = station.clone();
    let play_action = api
        .action(ctx, locale.t("play_station"), move |act_ctx, act_api, _| {
            play_station(act_ctx, act_api, play_station_val.clone());
        })
        .with_icon(WoxImage::svg(ICON_PLAY_SVG))
        .with_prevent_hide(true);

    let fav_station = station.clone();
    let fav_session = session_key.to_string();
    let fav_id = id.clone();
    let fav_action = api
        .action(
            ctx,
            locale.t(if saved {
                "remove_favorite"
            } else {
                "add_favorite"
            }),
            move |act_ctx, act_api, _| {
                set_favorite(
                    act_ctx,
                    act_api,
                    &fav_session,
                    fav_station.clone(),
                    !saved,
                    Some(fav_id.clone()),
                );
            },
        )
        .with_icon(WoxImage::svg(if saved {
            ICON_REMOVE_FAV_SVG
        } else {
            ICON_ADD_FAV_SVG
        }))
        .with_prevent_hide(true);

    let mut restore_data = ContextData::new();
    restore_data.insert("kind".to_string(), "station".to_string());
    restore_data.insert("stationuuid".to_string(), station.stationuuid.clone());

    QueryResult::new(&station.name)
        .with_id(id)
        .with_identity_key(&station.stationuuid)
        .with_restore(QueryResultRestore::new().with_data(restore_data))
        .with_subtitle(station_subtitle(station, locale))
        .with_icon(icon)
        .with_group(group, group_score)
        .with_tails(tails)
        .with_actions(vec![play_action, fav_action])
}

fn filter_scope_label(filter: &StationFilter, locale: &RadioLocale) -> (bool, String) {
    let mut selections = Vec::new();
    for group in FILTER_GROUPS {
        if let Some(val) = group.filter_value(filter) {
            selections.push(group.label(locale, val, val));
        }
    }
    let filtered = !selections.is_empty();
    let scope = if selections.is_empty() {
        locale.t("all_stations")
    } else {
        selections.join(" · ")
    };
    (filtered, scope)
}

fn quick_action_restore(kind: &str, filter: &StationFilter) -> (String, QueryResultRestore) {
    let mut data = ContextData::new();
    data.insert("kind".to_string(), kind.to_string());
    if let Some(g) = &filter.genre {
        data.insert("genre".to_string(), g.clone());
    }
    if let Some(c) = &filter.country {
        data.insert("country".to_string(), c.clone());
    }
    if let Some(l) = &filter.language {
        data.insert("language".to_string(), l.clone());
    }
    let identity_key = if filter.is_empty() {
        format!("radio:action:{kind}")
    } else {
        format!(
            "radio:action:{kind}:{}:{}:{}",
            filter.genre.as_deref().unwrap_or(""),
            filter.country.as_deref().unwrap_or(""),
            filter.language.as_deref().unwrap_or("")
        )
    };
    let restore = QueryResultRestore::new()
        .with_data(data)
        .with_exclude_from_homepage(true);
    (identity_key, restore)
}

fn build_next_result(
    ctx: &Context,
    api: &WoxApi,
    filter: &StationFilter,
    locale: &'static RadioLocale,
) -> QueryResult {
    let (_, scope) = filter_scope_label(filter, locale);
    let (identity_key, restore) = quick_action_restore("next", filter);
    let next_filter = filter.clone();
    let next_action = api
        .action(ctx, locale.t("play_next"), move |act_ctx, act_api, _| {
            change_station(act_ctx, act_api, &next_filter, false, locale);
        })
        .with_prevent_hide(true);

    QueryResult::new(locale.t("next_station"))
        .with_id("next")
        .with_identity_key(identity_key)
        .with_restore(restore)
        .with_subtitle(
            locale.t_msg(&RadioMessage::key("next_in_scope").with("scope", scope.as_str())),
        )
        .with_icon(WoxImage::svg(ICON_NEXT_SVG))
        .with_group(locale.t("quick_listen"), 100)
        .with_score(100)
        .with_actions(vec![next_action])
}

fn build_explore_result(
    ctx: &Context,
    api: &WoxApi,
    filter: &StationFilter,
    locale: &'static RadioLocale,
) -> QueryResult {
    let (filtered, scope) = filter_scope_label(filter, locale);
    let (identity_key, restore) = quick_action_restore("explore", filter);
    let explore_filter = filter.clone();
    let explore_action = api
        .action(ctx, locale.t("play_random"), move |act_ctx, act_api, _| {
            change_station(act_ctx, act_api, &explore_filter, true, locale);
        })
        .with_prevent_hide(true);

    QueryResult::new(locale.t(if filtered {
        "explore_elsewhere"
    } else {
        "random_station"
    }))
    .with_id("explore")
    .with_identity_key(identity_key)
    .with_restore(restore)
    .with_subtitle(
        locale.t_msg(
            &RadioMessage::key(if filtered {
                "random_outside"
            } else {
                "random_all"
            })
            .with("scope", scope.as_str()),
        ),
    )
    .with_icon(WoxImage::svg(ICON_RANDOM_SVG))
    .with_group(locale.t("quick_listen"), 100)
    .with_score(90)
    .with_actions(vec![explore_action])
}

fn update_all_views(api: &WoxApi) {
    enum ViewTask {
        Preview {
            session_key: String,
            ctx: Context,
            update: PreviewUpdate,
        },
        RowTail {
            ctx: Context,
            result_id: String,
            tails: Vec<QueryResultTail>,
        },
    }

    let mut tasks = Vec::new();
    {
        let mut guard = lock_state();
        let current_station_id = guard
            .playback
            .station
            .as_ref()
            .map(|s| format!("station:{}", s.stationuuid))
            .unwrap_or_default();
        let is_fav = guard
            .playback
            .station
            .as_ref()
            .map(|s| is_favorite_in(&guard.favorites, &s.stationuuid))
            .unwrap_or(false);
        let playback = guard.playback.clone();

        for (session_key, session) in guard.sessions.iter_mut() {
            if let Some(ctx) = session.result_ctx.clone() {
                if let Some(update) =
                    compute_preview_update(&session.view, &playback, is_fav, Some(session.locale))
                {
                    tasks.push(ViewTask::Preview {
                        session_key: session_key.clone(),
                        ctx: ctx.clone(),
                        update,
                    });
                }

                let mut ids_to_update = Vec::new();
                if !session.marked_station_id.is_empty()
                    && session.result_ids.contains(&session.marked_station_id)
                {
                    ids_to_update.push(session.marked_station_id.clone());
                }
                if !current_station_id.is_empty()
                    && current_station_id != session.marked_station_id
                    && session.result_ids.contains(&current_station_id)
                {
                    ids_to_update.push(current_station_id.clone());
                }
                for id in ids_to_update {
                    let tails = if id == current_station_id {
                        playing_tail(&playback, session.locale)
                    } else {
                        Vec::new()
                    };
                    tasks.push(ViewTask::RowTail {
                        ctx: ctx.clone(),
                        result_id: id,
                        tails,
                    });
                }
                session.marked_station_id = current_station_id.clone();
            }
        }
    }

    for task in tasks {
        match task {
            ViewTask::Preview {
                session_key,
                ctx,
                update,
            } => {
                let (next_chrome, next_radii) = match &update {
                    PreviewUpdate::Full { chrome, radii, .. } => {
                        (Some(chrome.clone()), Some(radii.clone()))
                    }
                    PreviewUpdate::RadiiOnly { radii, .. } => (None, Some(radii.clone())),
                };
                if send_preview_update(&ctx, api, update) {
                    let mut guard = lock_state();
                    if let Some(session) = guard.sessions.get_mut(&session_key) {
                        if let Some(c) = next_chrome {
                            session.view.sent_chrome = Some(c);
                        }
                        if let Some(r) = next_radii {
                            session.view.sent_radii = Some(r);
                        }
                    }
                } else {
                    let mut guard = lock_state();
                    if let Some(session) = guard.sessions.get_mut(&session_key) {
                        session.view.sent_chrome = None;
                        session.view.sent_radii = None;
                    }
                }
            }
            ViewTask::RowTail {
                ctx,
                result_id,
                tails,
            } => {
                api.update_result(&ctx, UpdatableResult::new(result_id).with_tails(tails));
            }
        }
    }
}

fn save_station_list(ctx: &Context, api: &WoxApi, key: &str, list: &[Station]) {
    if let Ok(encoded) = serde_json::to_string(list) {
        api.set_setting(ctx, SetSettingOption::new(key, encoded));
    }
}

fn extract_host_port(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let (default_port, rest) =
        if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
            ("443", &trimmed[8..])
        } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
            ("80", &trimmed[7..])
        } else {
            return None;
        };
    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }
    let host_part = authority.rsplit('@').next().unwrap_or(authority);
    if host_part.starts_with('[') {
        let end = host_part.find(']')?;
        let host = host_part[1..end].trim().to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        let port = host_part[end + 1..].strip_prefix(':').unwrap_or("").trim();
        return if port.is_empty() || port == default_port {
            Some(host)
        } else {
            Some(format!("{host}:{port}"))
        };
    }
    let mut parts = host_part.splitn(2, ':');
    let host = parts
        .next()?
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    match parts.next().map(str::trim) {
        Some(port) if !port.is_empty() && port != default_port => Some(format!("{host}:{port}")),
        _ => Some(host),
    }
}

fn split_host_port(value: &str) -> (&str, Option<&str>) {
    if let Some((h, p)) = value.rsplit_once(':') {
        if !h.is_empty() && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
            return (h, Some(p));
        }
    }
    (value, None)
}

fn host_matches_pattern(target: &str, pattern: &str) -> bool {
    let target = target.trim().to_ascii_lowercase();
    let pattern = pattern.trim().to_ascii_lowercase();
    if target.is_empty() || pattern.is_empty() {
        return false;
    }
    let (target_host, target_port) = split_host_port(&target);
    let (pat_host, pat_port) = split_host_port(&pattern);
    if let Some(pp) = pat_port {
        if target_port != Some(pp) {
            return false;
        }
    }
    if let Some(suffix) = pat_host.strip_prefix("*.") {
        if suffix.is_empty() || suffix.contains('*') {
            return false;
        }
        return target_host.ends_with(&format!(".{suffix}"));
    }
    target_host == pat_host
}

fn host_is_allowed(target: &str, allowed: &[String]) -> bool {
    allowed.iter().any(|pat| host_matches_pattern(target, pat))
}

fn list_allowed_hosts(ctx: &Context, api: &WoxApi) -> Vec<String> {
    let perms = api.list_network_permissions(ctx, ListNetworkPermissionsOption::default());
    perms
        .manifest_hosts
        .into_iter()
        .chain(perms.granted_hosts)
        .map(|h| h.to_ascii_lowercase())
        .collect()
}

fn ensure_stream_network_permission(
    ctx: &Context,
    api: &WoxApi,
    stream_url: &str,
    reason: &str,
) -> Result<Vec<String>, String> {
    let mut allowed = list_allowed_hosts(ctx, api);

    let Some(target) = extract_host_port(stream_url) else {
        return Ok(allowed);
    };
    if host_is_allowed(&target, &allowed) {
        return Ok(allowed);
    }

    let req = NetworkPermissionRequestOption::new(vec![target.clone()]).with_reason(reason);
    let res = api.request_network_permission(ctx, req);
    for h in res.granted_hosts {
        let lower = h.to_ascii_lowercase();
        if !allowed.contains(&lower) {
            allowed.push(lower);
        }
    }
    if host_is_allowed(&target, &allowed) {
        Ok(allowed)
    } else {
        Err(target)
    }
}

fn start_station_stream(
    ctx: &Context,
    api: &WoxApi,
    station: &Station,
    locale: &'static RadioLocale,
    allowed_hosts: &[String],
    volume: i32,
) {
    let artwork_url = if station.favicon.starts_with("https://")
        && extract_host_port(&station.favicon)
            .map(|h| host_is_allowed(&h, allowed_hosts))
            .unwrap_or(false)
    {
        station.favicon.clone()
    } else {
        String::new()
    };
    let metadata = AudioMetadata {
        title: station.name.clone(),
        artist: station_subtitle(station, locale),
        album: locale.t("radio_name"),
        artwork_url,
        artwork_path: String::new(),
        can_next: true,
        can_previous: false,
    };

    let opt = PlayAudioOption::media_url(station.url_resolved.clone())
        .volume(volume)
        .spectrum_bands(8)
        .metadata(metadata);

    let res = api.play_audio(
        ctx,
        opt,
        Some(Box::new(|ev_ctx, ev_api, ev| {
            handle_audio_event(ev_ctx, ev_api, ev);
        })),
    );

    if !res.success {
        api.log(
            ctx,
            LogLevel::Warning,
            format!(
                "Radio PlayAudio failed for {} ({}): {}",
                station.name, station.stationuuid, res.err_msg
            ),
        );
    }

    {
        let mut guard = lock_state();
        let still_same_station = guard
            .playback
            .station
            .as_ref()
            .map(|s| s.stationuuid == station.stationuuid)
            .unwrap_or(false);
        if still_same_station {
            if res.success {
                guard.playback.session_id = Some(res.session_id);
            } else {
                guard.playback.status = PlaybackStatus::Error;
                guard.playback.session_id = None;
                guard.playback.has_played = false;
                guard.playback.playing_since_ms = 0;
                guard.playback.reconnect_attempts = 0;
                guard.playback.error = Some(if res.err_msg.is_empty() {
                    RadioMessage::key("stream_unavailable")
                } else {
                    RadioMessage::key("stream_failed").with("error", res.err_msg)
                });
            }
        }
    }
    update_all_views(api);
}

fn reconnect_station(
    ctx: &Context,
    api: &WoxApi,
    station: Station,
    locale: &'static RadioLocale,
    attempt: u32,
) {
    let allowed_hosts = list_allowed_hosts(ctx, api);
    if let Some(target) = extract_host_port(&station.url_resolved) {
        if !host_is_allowed(&target, &allowed_hosts) {
            let mut guard = lock_state();
            if guard
                .playback
                .station
                .as_ref()
                .map(|s| s.stationuuid == station.stationuuid)
                .unwrap_or(false)
            {
                guard.playback.status = PlaybackStatus::Error;
                guard.playback.session_id = None;
                guard.playback.has_played = false;
                guard.playback.playing_since_ms = 0;
                guard.playback.reconnect_attempts = 0;
                guard.playback.error =
                    Some(RadioMessage::key("network_permission_denied").with("host", target));
            }
            drop(guard);
            update_all_views(api);
            return;
        }
    }

    let volume = {
        let guard = lock_state();
        let still_reconnecting = guard
            .playback
            .station
            .as_ref()
            .map(|s| s.stationuuid == station.stationuuid)
            .unwrap_or(false)
            && guard.playback.status == PlaybackStatus::Connecting
            && guard.playback.session_id.is_none();
        if !still_reconnecting {
            return;
        }
        guard.playback.volume
    };

    api.log(
        ctx,
        LogLevel::Info,
        format!(
            "Radio auto-reconnecting {} (attempt {}/{})",
            station.name, attempt, MAX_STREAM_RECONNECT_ATTEMPTS
        ),
    );
    update_all_views(api);
    start_station_stream(ctx, api, &station, locale, &allowed_hosts, volume);
}

fn play_station(ctx: &Context, api: &WoxApi, station: Station) {
    let locale = {
        let guard = lock_state();
        guard
            .sessions
            .get(&guard.last_session_key)
            .map(|s| s.locale)
            .unwrap_or_else(english)
    };

    let allowed_hosts = match ensure_stream_network_permission(
        ctx,
        api,
        &station.url_resolved,
        &locale.t("network_permission_reason"),
    ) {
        Ok(hosts) => hosts,
        Err(denied_host) => {
            let old_session_id = {
                let mut guard = lock_state();
                let old_id = guard.playback.session_id.take();
                guard.playback.station = Some(station);
                guard.playback.status = PlaybackStatus::Error;
                guard.playback.spectrum = None;
                guard.playback.has_played = false;
                guard.playback.playing_since_ms = 0;
                guard.playback.reconnect_attempts = 0;
                guard.playback.error =
                    Some(RadioMessage::key("network_permission_denied").with("host", denied_host));
                old_id
            };
            if let Some(old_id) = old_session_id {
                api.control_audio(
                    ctx,
                    ControlAudioOption::new(old_id, AudioControlAction::Stop),
                );
            }
            update_all_views(api);
            return;
        }
    };

    let (recent_snapshot, volume, old_session_id) = {
        let mut guard = lock_state();
        guard
            .recent
            .retain(|item| item.stationuuid != station.stationuuid);
        guard.recent.insert(0, station.clone());
        guard.recent.truncate(20);

        let old_session_id = guard.playback.session_id.take();
        guard.playback.station = Some(station.clone());
        guard.playback.status = PlaybackStatus::Connecting;
        guard.playback.spectrum = None;
        guard.playback.has_played = false;
        guard.playback.playing_since_ms = 0;
        guard.playback.reconnect_attempts = 0;
        guard.playback.error = None;
        (guard.recent.clone(), guard.playback.volume, old_session_id)
    };

    if let Some(old_id) = old_session_id {
        api.control_audio(
            ctx,
            ControlAudioOption::new(old_id, AudioControlAction::Stop),
        );
    }

    save_station_list(ctx, api, "recent", &recent_snapshot);
    update_all_views(api);
    start_station_stream(ctx, api, &station, locale, &allowed_hosts, volume);
}

fn handle_audio_event(ctx: &Context, api: &WoxApi, ev: AudioEvent) {
    enum FollowUp {
        None,
        UpdateViews,
        Reconnect {
            station: Station,
            locale: &'static RadioLocale,
            attempt: u32,
        },
        NextStation {
            filter: StationFilter,
            locale: &'static RadioLocale,
        },
    }

    let mut warning_log: Option<String> = None;

    let follow_up = {
        let mut guard = lock_state();
        if guard.playback.session_id.as_deref() != Some(ev.session_id.as_str()) {
            return;
        }
        let now = now_ms();
        let reset_reconnect_if_stable = |playback: &mut PlaybackState| {
            if playback.playing_since_ms > 0
                && now.saturating_sub(playback.playing_since_ms) >= STABLE_PLAYBACK_RESET_MS
            {
                playback.reconnect_attempts = 0;
            }
            playback.playing_since_ms = 0;
        };
        let active_locale = guard
            .sessions
            .get(&guard.last_session_key)
            .map(|s| s.locale)
            .unwrap_or_else(english);

        match ev.event_type {
            AudioEventType::Connecting => {
                reset_reconnect_if_stable(&mut guard.playback);
                guard.playback.status = PlaybackStatus::Connecting;
                guard.playback.error = None;
                FollowUp::UpdateViews
            }
            AudioEventType::Playing => {
                guard.playback.status = PlaybackStatus::Playing;
                guard.playback.error = None;
                guard.playback.has_played = true;
                if guard.playback.playing_since_ms == 0 {
                    guard.playback.playing_since_ms = now;
                }
                FollowUp::UpdateViews
            }
            AudioEventType::Paused => {
                guard.playback.playing_since_ms = 0;
                guard.playback.reconnect_attempts = 0;
                guard.playback.status = PlaybackStatus::Paused;
                FollowUp::UpdateViews
            }
            AudioEventType::Stopped => {
                guard.playback.status = PlaybackStatus::Stopped;
                guard.playback.spectrum = None;
                guard.playback.session_id = None;
                guard.playback.has_played = false;
                guard.playback.playing_since_ms = 0;
                guard.playback.reconnect_attempts = 0;
                FollowUp::UpdateViews
            }
            AudioEventType::Ended => {
                reset_reconnect_if_stable(&mut guard.playback);
                let station_name = guard
                    .playback
                    .station
                    .as_ref()
                    .map(|s| s.name.as_str())
                    .unwrap_or("unknown");
                warning_log = Some(format!(
                    "Radio stream ended unexpectedly for {station_name} (has_played={}, attempt={})",
                    guard.playback.has_played, guard.playback.reconnect_attempts
                ));
                if guard.playback.has_played
                    && guard.playback.reconnect_attempts < MAX_STREAM_RECONNECT_ATTEMPTS
                {
                    if let Some(station) = guard.playback.station.clone() {
                        guard.playback.reconnect_attempts += 1;
                        let attempt = guard.playback.reconnect_attempts;
                        guard.playback.status = PlaybackStatus::Connecting;
                        guard.playback.spectrum = None;
                        guard.playback.session_id = None;
                        guard.playback.error = None;
                        FollowUp::Reconnect {
                            station,
                            locale: active_locale,
                            attempt,
                        }
                    } else {
                        guard.playback.status = PlaybackStatus::Stopped;
                        guard.playback.spectrum = None;
                        guard.playback.session_id = None;
                        guard.playback.has_played = false;
                        guard.playback.reconnect_attempts = 0;
                        guard.playback.error = Some(RadioMessage::key("stream_ended"));
                        FollowUp::UpdateViews
                    }
                } else {
                    guard.playback.status = PlaybackStatus::Stopped;
                    guard.playback.spectrum = None;
                    guard.playback.session_id = None;
                    guard.playback.has_played = false;
                    guard.playback.reconnect_attempts = 0;
                    guard.playback.error = Some(RadioMessage::key("stream_ended"));
                    FollowUp::UpdateViews
                }
            }
            AudioEventType::Error => {
                reset_reconnect_if_stable(&mut guard.playback);
                let station_name = guard
                    .playback
                    .station
                    .as_ref()
                    .map(|s| s.name.as_str())
                    .unwrap_or("unknown");
                warning_log = Some(format!(
                    "Radio stream error for {station_name} (has_played={}, attempt={}): {}",
                    guard.playback.has_played, guard.playback.reconnect_attempts, ev.error
                ));
                if guard.playback.has_played
                    && guard.playback.reconnect_attempts < MAX_STREAM_RECONNECT_ATTEMPTS
                {
                    if let Some(station) = guard.playback.station.clone() {
                        guard.playback.reconnect_attempts += 1;
                        let attempt = guard.playback.reconnect_attempts;
                        guard.playback.status = PlaybackStatus::Connecting;
                        guard.playback.spectrum = None;
                        guard.playback.session_id = None;
                        guard.playback.error = None;
                        FollowUp::Reconnect {
                            station,
                            locale: active_locale,
                            attempt,
                        }
                    } else {
                        guard.playback.status = PlaybackStatus::Error;
                        guard.playback.spectrum = None;
                        guard.playback.session_id = None;
                        guard.playback.has_played = false;
                        guard.playback.reconnect_attempts = 0;
                        guard.playback.error = Some(if ev.error.is_empty() {
                            RadioMessage::key("stream_unavailable")
                        } else {
                            RadioMessage::key("stream_failed").with("error", ev.error)
                        });
                        FollowUp::UpdateViews
                    }
                } else {
                    guard.playback.status = PlaybackStatus::Error;
                    guard.playback.spectrum = None;
                    guard.playback.session_id = None;
                    guard.playback.has_played = false;
                    guard.playback.reconnect_attempts = 0;
                    guard.playback.error = Some(if ev.error.is_empty() {
                        RadioMessage::key("stream_unavailable")
                    } else {
                        RadioMessage::key("stream_failed").with("error", ev.error)
                    });
                    FollowUp::UpdateViews
                }
            }
            AudioEventType::Spectrum => {
                guard.playback.spectrum = Some(ev.spectrum);
                FollowUp::UpdateViews
            }
            AudioEventType::Control => {
                if ev.control == AudioControlCommand::Next {
                    let (filter, locale) = guard
                        .sessions
                        .get(&guard.last_session_key)
                        .map(|s| (s.filter.clone(), s.locale))
                        .unwrap_or_else(|| (StationFilter::default(), english()));
                    FollowUp::NextStation { filter, locale }
                } else {
                    FollowUp::None
                }
            }
            _ => FollowUp::None,
        }
    };

    if let Some(msg) = warning_log {
        api.log(ctx, LogLevel::Warning, msg);
    }

    match follow_up {
        FollowUp::None => {}
        FollowUp::UpdateViews => update_all_views(api),
        FollowUp::Reconnect {
            station,
            locale,
            attempt,
        } => {
            reconnect_station(ctx, api, station, locale, attempt);
        }
        FollowUp::NextStation { filter, locale } => {
            change_station(ctx, api, &filter, false, locale);
        }
    }
}

fn toggle_playback(ctx: &Context, api: &WoxApi) {
    let (session_id, action, next_status) = {
        let guard = lock_state();
        let Some(sid) = guard.playback.session_id.clone() else {
            return;
        };
        let (action, next_status) = match guard.playback.status {
            PlaybackStatus::Paused => (AudioControlAction::Resume, PlaybackStatus::Playing),
            PlaybackStatus::Playing | PlaybackStatus::Connecting => {
                (AudioControlAction::Pause, PlaybackStatus::Paused)
            }
            _ => return,
        };
        (sid, action, next_status)
    };
    let opt = ControlAudioOption::new(session_id.clone(), action);
    let res = api.control_audio(ctx, opt);
    if res.success {
        let mut guard = lock_state();
        if guard.playback.session_id.as_deref() == Some(session_id.as_str()) {
            guard.playback.status = next_status;
            if next_status == PlaybackStatus::Paused {
                guard.playback.playing_since_ms = 0;
                guard.playback.reconnect_attempts = 0;
            }
        }
        drop(guard);
        update_all_views(api);
    }
}

fn set_volume(ctx: &Context, api: &WoxApi, value: i32) {
    let clamped = value.clamp(0, 100);
    let session_id = {
        let mut guard = lock_state();
        guard.playback.volume = clamped;
        guard.playback.session_id.clone()
    };
    if let Some(sid) = session_id {
        api.control_audio(ctx, ControlAudioOption::set_volume(sid, clamped));
    }
    update_all_views(api);
}

fn set_favorite(
    ctx: &Context,
    api: &WoxApi,
    session_key: &str,
    station: Station,
    saved: bool,
    selected_result_id: Option<String>,
) {
    let (next_favorites, result_ctx) = {
        let mut guard = lock_state();
        if is_favorite_in(&guard.favorites, &station.stationuuid) == saved {
            return;
        }
        if saved {
            guard
                .favorites
                .retain(|s| s.stationuuid != station.stationuuid);
            guard.favorites.insert(0, station);
            guard.favorites.truncate(100);
        } else {
            guard
                .favorites
                .retain(|s| s.stationuuid != station.stationuuid);
        }
        let result_ctx = guard
            .sessions
            .get(session_key)
            .and_then(|s| s.result_ctx.clone());
        (guard.favorites.clone(), result_ctx)
    };

    save_station_list(ctx, api, "favorites", &next_favorites);
    update_all_views(api);

    if let Some(rctx) = result_ctx {
        let mut param = RefreshQueryParam::default().preserve_selected_index(true);
        if let Some(id) = selected_result_id {
            param = param.selected_result_id(id);
        }
        api.refresh_query(&rctx, param);
    }
}

fn change_station(
    ctx: &Context,
    api: &WoxApi,
    filter: &StationFilter,
    outside: bool,
    locale: &RadioLocale,
) {
    let (current_id, fallback_pool) = {
        let guard = lock_state();
        let current_id = guard
            .playback
            .station
            .as_ref()
            .map(|s| s.stationuuid.clone())
            .unwrap_or_default();
        let mut pool = guard.favorites.clone();
        pool.extend(guard.recent.iter().cloned());
        (current_id, pool)
    };

    let chosen = choose_station_from_db(ctx, api, filter, &current_id, outside).or_else(|| {
        let seed = pseudo_random_usize(fallback_pool.len() as u64);
        choose_station(&fallback_pool, filter, &current_id, outside, seed).cloned()
    });

    match chosen {
        Some(station) => play_station(ctx, api, station),
        None => {
            let msg = locale.t(if outside { "no_outside" } else { "no_next" });
            api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
        }
    }
}

fn handle_woxview_event(
    ctx: &Context,
    api: &WoxApi,
    session_key: &str,
    event: WoxViewPreviewEvent,
) {
    match event.event_type.as_str() {
        "show" => {
            {
                let mut guard = lock_state();
                if let Some(session) = guard.sessions.get_mut(session_key) {
                    session.view.visible = true;
                }
            }
            update_all_views(api);
            return;
        }
        "hide" => {
            let mut guard = lock_state();
            if let Some(session) = guard.sessions.get_mut(session_key) {
                session.view.hide();
            }
            return;
        }
        _ => {}
    }

    match event.handler.as_str() {
        "toggle" => toggle_playback(ctx, api),
        "next" => {
            let (filter, locale) = {
                let guard = lock_state();
                guard
                    .sessions
                    .get(session_key)
                    .map(|s| (s.filter.clone(), s.locale))
                    .unwrap_or_else(|| (StationFilter::default(), english()))
            };
            change_station(ctx, api, &filter, false, locale);
        }
        "favorite" => {
            let target = {
                let guard = lock_state();
                guard
                    .playback
                    .station
                    .clone()
                    .map(|s| (s.clone(), !is_favorite_in(&guard.favorites, &s.stationuuid)))
            };
            if let Some((station, next_saved)) = target {
                set_favorite(ctx, api, session_key, station, next_saved, None);
            }
        }
        "volume" => {
            if let Some(val) = event
                .args
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_f64())
            {
                set_volume(ctx, api, val.round() as i32);
            }
        }
        _ => {}
    }
}

fn refresh_all_session_queries(api: &WoxApi) {
    let contexts: Vec<Context> = {
        let guard = lock_state();
        guard
            .sessions
            .values()
            .filter_map(|s| s.result_ctx.clone())
            .collect()
    };
    for ctx in contexts {
        api.refresh_query(
            &ctx,
            RefreshQueryParam::default().preserve_selected_index(true),
        );
    }
}

fn schedule_alarm_ephemeral(ctx: &Context, api: &WoxApi, name: &str, delay_ms: i64, data: &str) {
    let res = api.create_alarm(
        ctx,
        CreateAlarmOption::after(name, delay_ms)
            .with_data(data)
            .persist_across_sessions(false),
    );
    if !res.success {
        api.log(
            ctx,
            LogLevel::Error,
            format!("Radio alarm {name} failed to schedule: {}", res.err_msg),
        );
    }
}

#[derive(Default)]
pub struct RadioPlugin;

impl WoxPlugin for RadioPlugin {
    fn init(&mut self, ctx: &Context, api: &WoxApi, params: InitParams) -> PluginResult<()> {
        let is_macos = params.platform.eq_ignore_ascii_case("darwin");
        let stored_favorites = api.get_setting(ctx, "favorites");
        let stored_recent = api.get_setting(ctx, "recent");
        let favorites = parse_saved_stations(&stored_favorites, 100);
        let recent = parse_saved_stations(&stored_recent, 20);

        let catalog_info = load_meta_and_categories(ctx, api);
        let (catalog_count, categories, updated_at_ms) = match catalog_info {
            Ok((meta, cats)) => (meta.count, cats, meta.updated_at_ms),
            Err(err) => {
                api.log(
                    ctx,
                    LogLevel::Error,
                    format!("Radio catalog load error: {err}"),
                );
                (0, Categories::default(), 0)
            }
        };

        let needs_quick = catalog_count == 0;
        let age_ms = now_ms().saturating_sub(updated_at_ms);
        let needs_refresh = updated_at_ms <= 0 || age_ms >= REFRESH_INTERVAL_MS;

        {
            let mut guard = lock_state();
            guard.is_macos = is_macos;
            guard.favorites = favorites;
            guard.recent = recent;
            guard.catalog_count = catalog_count;
            guard.categories = categories;
            guard.sync_scheduled = needs_quick || needs_refresh;
        }

        if needs_quick {
            schedule_alarm_ephemeral(ctx, api, "catalog_sync_quick", 150, "");
        } else if needs_refresh {
            schedule_alarm_ephemeral(ctx, api, "catalog_sync_refresh", 500, "");
        } else {
            let remaining = (REFRESH_INTERVAL_MS - age_ms).max(1_000);
            schedule_alarm_ephemeral(ctx, api, "catalog_sync_refresh", remaining, "");
        }

        api.on_leave_plugin_query(ctx, |leave_ctx, _| {
            let mut guard = lock_state();
            guard.sessions.remove(&leave_ctx.session_id);
        });

        api.on_unload(ctx, |unload_ctx, unload_api| {
            let session_id = {
                let mut guard = lock_state();
                guard.sessions.clear();
                guard.playback.status = PlaybackStatus::Stopped;
                guard.playback.spectrum = None;
                guard.playback.has_played = false;
                guard.playback.playing_since_ms = 0;
                guard.playback.reconnect_attempts = 0;
                guard.playback.session_id.take()
            };
            if let Some(sid) = session_id {
                unload_api.control_audio(
                    unload_ctx,
                    ControlAudioOption::new(sid, AudioControlAction::Stop),
                );
            }
            let _ = unload_api.clear_all_alarms(unload_ctx);
        });

        Ok(())
    }

    fn query(&mut self, ctx: &Context, api: &WoxApi, query: Query) -> PluginResult<QueryResponse> {
        let session_key = if !query.session_id.is_empty() {
            query.session_id.clone()
        } else {
            ctx.session_id.clone()
        };

        let selected = |raw: Option<&String>| -> Option<String> {
            raw.map(|s| s.trim())
                .filter(|s| !s.is_empty() && *s != "all")
                .map(|s| s.to_string())
        };
        let filter = StationFilter {
            genre: selected(
                query
                    .refinements
                    .get("genre")
                    .or_else(|| query.context_data.get("radio_genre")),
            ),
            country: selected(
                query
                    .refinements
                    .get("country")
                    .or_else(|| query.context_data.get("radio_country")),
            ),
            language: selected(
                query
                    .refinements
                    .get("language")
                    .or_else(|| query.context_data.get("radio_language")),
            ),
        };

        let locale_tag = api.get_translation(ctx, "radio_locale");
        let locale = radio_locale(&locale_tag);

        let (
            is_macos,
            categories,
            catalog_count,
            catalog_unavailable,
            playback,
            favorites,
            recent,
            doc_id,
            view_visible,
            locale_changed,
        ) = {
            let mut guard = lock_state();
            let is_macos = guard.is_macos;
            let categories = guard.categories.clone();
            let catalog_count = guard.catalog_count;
            let catalog_unavailable = guard.catalog_unavailable;
            let playback = guard.playback.clone();
            let favorites = guard.favorites.clone();
            let recent = guard.recent.clone();
            guard.last_session_key = session_key.clone();
            let session = guard.sessions.entry(session_key.clone()).or_default();
            session.filter = filter.clone();
            session.result_ctx = Some(ctx.clone());
            let locale_changed = session.locale.tag != locale.tag;
            session.locale = locale;
            (
                is_macos,
                categories,
                catalog_count,
                catalog_unavailable,
                playback,
                favorites,
                recent,
                session.view.document_id.clone(),
                session.view.visible,
                locale_changed,
            )
        };

        if locale_changed && view_visible {
            update_all_views(api);
        }

        let trigger = if query.trigger_keyword.is_empty() {
            "radio"
        } else {
            query.trigger_keyword.as_str()
        };

        let (filtered, _) = filter_scope_label(&filter, locale);

        let mut results = vec![
            build_next_result(ctx, api, &filter, locale),
            build_explore_result(ctx, api, &filter, locale),
        ];

        if catalog_count > 0 {
            results.extend(build_category_results(
                ctx,
                api,
                &categories,
                &query.search,
                &filter,
                &format!("{trigger} "),
                locale,
            ));
        }

        let mut seen = HashSet::new();
        let term = query.search.trim().to_ascii_lowercase();

        for saved in &favorites {
            let station = if catalog_count > 0 {
                find_station(ctx, api, &saved.stationuuid).unwrap_or_else(|| saved.clone())
            } else {
                saved.clone()
            };
            if !matches_saved_station(&station, &filter, &term) {
                continue;
            }
            seen.insert(station.stationuuid.clone());
            results.push(station_result(
                ctx,
                api,
                &station,
                locale,
                locale.t("favorites"),
                40,
                &playback,
                &favorites,
                &session_key,
            ));
        }

        if (query.search.is_empty() && !filtered) || catalog_count == 0 {
            for station in &recent {
                if !seen.contains(&station.stationuuid)
                    && matches_filter(station, &filter)
                    && station.name.to_ascii_lowercase().contains(&term)
                {
                    seen.insert(station.stationuuid.clone());
                    results.push(station_result(
                        ctx,
                        api,
                        station,
                        locale,
                        locale.t("recently_played"),
                        30,
                        &playback,
                        &favorites,
                        &session_key,
                    ));
                }
            }
        }

        if catalog_count > 0 {
            for station in query_stations(ctx, api, &query.search, &filter, 100) {
                if seen.insert(station.stationuuid.clone()) {
                    results.push(station_result(
                        ctx,
                        api,
                        &station,
                        locale,
                        locale.t("stations"),
                        10,
                        &playback,
                        &favorites,
                        &session_key,
                    ));
                }
            }
        } else {
            results.push(
                QueryResult::new(locale.t(if catalog_unavailable {
                    "directory_unavailable"
                } else {
                    "directory_loading"
                }))
                .with_id("directory-status")
                .with_subtitle(locale.t(if catalog_unavailable {
                    "directory_retry"
                } else {
                    "directory_auto_show"
                }))
                .with_icon(radio_icon()),
            );
        }

        let result_ids: HashSet<String> = results.iter().map(|r| r.id.clone()).collect();
        let marked_id = playback
            .station
            .as_ref()
            .map(|s| format!("station:{}", s.stationuuid))
            .unwrap_or_default();
        {
            let mut guard = lock_state();
            if let Some(session) = guard.sessions.get_mut(&session_key) {
                session.result_ids = result_ids;
                session.marked_station_id = marked_id;
            }
        }

        let mut response = QueryResponse::from_results(results)
            .with_layout(QueryLayout::default().preview_width_ratio(0.42));

        if catalog_count > 0 {
            response = response.with_refinements(build_refinements(
                &categories,
                &filter,
                &query,
                locale,
                is_macos,
            ));
        }

        if !view_visible {
            let is_fav = playback
                .station
                .as_ref()
                .map(|s| is_favorite_in(&favorites, &s.stationuuid))
                .unwrap_or(false);
            let initial_data = build_initial_preview_data(&playback, is_fav, locale);
            let session_for_cb = session_key;
            let preview: WoxPreview =
                api.wox_view_preview(doc_id, initial_data, move |ev_ctx, ev_api, _, _, ev| {
                    handle_woxview_event(ev_ctx, ev_api, &session_for_cb, ev);
                });
            response = response.with_plugin_preview(preview);
        }

        Ok(response)
    }

    fn on_alarm(&mut self, ctx: &Context, api: &WoxApi, alarm: PluginAlarm) -> PluginResult<()> {
        match alarm.name.as_str() {
            "catalog_sync_quick" => match sync_quick(ctx, api) {
                Ok(_count) => {
                    if let Ok((meta, cats)) = load_meta_and_categories(ctx, api) {
                        let mut guard = lock_state();
                        guard.catalog_count = meta.count;
                        guard.categories = cats;
                        guard.catalog_unavailable = false;
                    }
                    refresh_all_session_queries(api);
                    schedule_alarm_ephemeral(ctx, api, "catalog_sync_page", 200, "0");
                }
                Err(err) => {
                    api.log(
                        ctx,
                        LogLevel::Error,
                        format!("Radio quick sync failed: {err}"),
                    );
                    let empty = {
                        let mut guard = lock_state();
                        if guard.catalog_count == 0 {
                            guard.catalog_unavailable = true;
                            true
                        } else {
                            false
                        }
                    };
                    if empty {
                        refresh_all_session_queries(api);
                    }
                    schedule_alarm_ephemeral(ctx, api, "catalog_sync_quick", RETRY_INTERVAL_MS, "");
                }
            },
            "catalog_sync_page" => {
                let page: usize = alarm.data.trim().parse().unwrap_or(0);
                match sync_page(ctx, api, page) {
                    Ok(PageSyncOutcome::MorePages(next_page)) => {
                        schedule_alarm_ephemeral(
                            ctx,
                            api,
                            "catalog_sync_page",
                            200,
                            &next_page.to_string(),
                        );
                    }
                    Ok(PageSyncOutcome::Completed(_count)) => {
                        if let Ok((meta, cats)) = load_meta_and_categories(ctx, api) {
                            let mut guard = lock_state();
                            guard.catalog_count = meta.count;
                            guard.categories = cats;
                            guard.catalog_unavailable = false;
                        }
                        refresh_all_session_queries(api);
                        schedule_alarm_ephemeral(
                            ctx,
                            api,
                            "catalog_sync_refresh",
                            REFRESH_INTERVAL_MS,
                            "",
                        );
                    }
                    Err(err) => {
                        api.log(
                            ctx,
                            LogLevel::Error,
                            format!("Radio page {page} sync failed: {err}"),
                        );
                        schedule_alarm_ephemeral(
                            ctx,
                            api,
                            "catalog_sync_refresh",
                            RETRY_INTERVAL_MS,
                            "",
                        );
                    }
                }
            }
            "catalog_sync_refresh" => {
                schedule_alarm_ephemeral(ctx, api, "catalog_sync_page", 150, "0");
            }
            _ => {}
        }
        Ok(())
    }

    fn restore_query_result(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        request: RestoreQueryResultRequest,
    ) -> PluginResult<Option<QueryResult>> {
        let locale_tag = api.get_translation(ctx, "radio_locale");
        let locale = radio_locale(&locale_tag);
        let kind = request.data.get("kind").map(String::as_str).unwrap_or("");

        if kind == "next" || kind == "explore" {
            let filter_val = |k: &str| {
                request
                    .data
                    .get(k)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty() && *s != "all")
                    .map(String::from)
            };
            let filter = StationFilter {
                genre: filter_val("genre"),
                country: filter_val("country"),
                language: filter_val("language"),
            };
            return Ok(Some(if kind == "next" {
                build_next_result(ctx, api, &filter, locale)
            } else {
                build_explore_result(ctx, api, &filter, locale)
            }));
        }

        let uuid = request
            .data
            .get("stationuuid")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(request.identity_key.as_str())
            .trim();
        if uuid.is_empty() {
            return Ok(None);
        }

        let (catalog_count, favorites, recent, playback, session_key) = {
            let guard = lock_state();
            (
                guard.catalog_count,
                guard.favorites.clone(),
                guard.recent.clone(),
                guard.playback.clone(),
                guard.last_session_key.clone(),
            )
        };

        let (catalog_station, catalog_err) = if catalog_count > 0 {
            match find_station_result(ctx, api, uuid) {
                Ok(station) => (station, None),
                Err(err) => (None, Some(err)),
            }
        } else {
            (None, None)
        };
        let fav_station = favorites.iter().find(|s| s.stationuuid == uuid).cloned();
        let recent_station = recent.iter().find(|s| s.stationuuid == uuid).cloned();

        let Some(station) = catalog_station
            .or_else(|| fav_station.clone())
            .or_else(|| recent_station.clone())
        else {
            if let Some(err) = catalog_err {
                return Err(err);
            }
            if catalog_count == 0 {
                return Err("Radio station catalog is not ready yet".to_string());
            }
            return Ok(None);
        };

        let (group, group_score) = if fav_station.is_some() {
            (locale.t("favorites"), 40)
        } else if recent_station.is_some() {
            (locale.t("recently_played"), 30)
        } else {
            (locale.t("stations"), 10)
        };

        Ok(Some(station_result(
            ctx,
            api,
            &station,
            locale,
            group,
            group_score,
            &playback,
            &favorites,
            &session_key,
        )))
    }

    fn get_widget_snapshots(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: GetWidgetSnapshotsOption,
    ) -> PluginResult<GetWidgetSnapshotsResult> {
        widget::snapshots(ctx, api, option)
    }

    fn run_widget_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: RunWidgetActionOption,
    ) -> PluginResult<RunWidgetActionResult> {
        widget::widget_action(ctx, api, option)
    }
}

export_wox_plugin!(RadioPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_saved_stations_skips_invalid_and_caps() {
        let raw = serde_json::json!([
            {"stationuuid": "a", "name": "One", "url_resolved": "https://a.example/1"},
            {"stationuuid": "", "name": "Bad", "url_resolved": "https://a.example/2"},
            {"stationuuid": "b", "name": "Two", "url_resolved": "https://a.example/3"}
        ])
        .to_string();
        let parsed = parse_saved_stations(&raw, 1);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].stationuuid, "a");
    }

    #[test]
    fn extract_host_port_handles_schemes_ports_ipv6_and_credentials() {
        assert_eq!(
            extract_host_port("https://lhttp.qingting.fm/live/20211647/64k.mp3"),
            Some("lhttp.qingting.fm".to_string())
        );
        assert_eq!(
            extract_host_port("HTTPS://Stream.Example.COM:443/live"),
            Some("stream.example.com".to_string())
        );
        assert_eq!(
            extract_host_port("http://user:pass@stream.example.com:8080/live?x=1"),
            Some("stream.example.com:8080".to_string())
        );
        assert_eq!(
            extract_host_port("http://[::1]:80/stream"),
            Some("::1".to_string())
        );
        assert_eq!(
            extract_host_port("https://[2001:DB8::1]:8443/stream"),
            Some("2001:db8::1:8443".to_string())
        );
    }

    #[test]
    fn host_matches_pattern_supports_exact_ports_and_wildcards() {
        assert!(host_matches_pattern(
            "lhttp.qingting.fm",
            "lhttp.qingting.fm"
        ));
        assert!(host_matches_pattern(
            "lhttp.qingting.fm:8080",
            "lhttp.qingting.fm"
        ));
        assert!(!host_matches_pattern(
            "lhttp.qingting.fm:8080",
            "lhttp.qingting.fm:9090"
        ));
        assert!(host_matches_pattern("cdn.qingting.fm", "*.qingting.fm"));
        assert!(!host_matches_pattern("qingting.fm", "*.qingting.fm"));
        assert!(!host_matches_pattern("evil-qingting.fm", "*.qingting.fm"));
    }
}
