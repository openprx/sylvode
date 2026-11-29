//! The shared `PostgreSQL` listener fans out bounded signals. The HTTP body authorizes an event
//! when polled, so an unread socket never accumulates pre-authorized record values.
use super::super::extension::actor;
use super::{
    expired, refusal, statement,
    viewer::{BindingId, Scopes, Tuple, snapshot, viewer_may_receive, visible_scopes},
};
use crate::{error::ApiError, events::hints::HintHub};
use axum::{
    Extension,
    extract::{Path, State},
    http::{HeaderValue, StatusCode},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use parking_lot::Mutex;
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use std::{collections::HashMap, convert::Infallible, sync::Arc, time::Duration};
use tokio::{
    sync::{broadcast, mpsc, watch},
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) enum Signal {
    Event(Uuid, Arc<Value>),
    Binding(Uuid, BindingId, i64),
    Resync(Uuid, Option<Uuid>),
    Reset(Option<Uuid>, Option<BindingId>, Option<Uuid>),
}
impl Signal {
    fn relevant(&self, ws: Uuid, user: Uuid) -> bool {
        match self {
            Self::Event(w, _) | Self::Binding(w, ..) => *w == ws,
            Self::Resync(w, u) => *w == ws && u.is_none_or(|id| id == user),
            Self::Reset(w, ..) => w.is_none_or(|id| id == ws),
        }
    }
}
#[derive(Default)]
struct Registry {
    total: usize,
    users: HashMap<(Uuid, Uuid), usize>,
    workspaces: HashMap<Uuid, usize>,
}
struct Permit {
    registry: Arc<Mutex<Registry>>,
    user: Uuid,
    ws: Uuid,
}
fn release<K: std::hash::Hash + Eq>(counts: &mut HashMap<K, usize>, key: &K) {
    if let Some(n) = counts.get_mut(key) {
        *n = n.saturating_sub(1);
        if *n == 0 {
            counts.remove(key);
        }
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut r = self.registry.lock();
        r.total = r.total.saturating_sub(1);
        release(&mut r.users, &(self.user, self.ws));
        release(&mut r.workspaces, &self.ws);
    }
}
fn acquire(registry: &Arc<Mutex<Registry>>, user: Uuid, ws: Uuid, factor: usize) -> Option<Permit> {
    let cfg = crate::config::runtime().api;
    let mut r = registry.lock();
    if r.total
        >= usize::try_from(cfg.max_plugin_event_streams)
            .ok()?
            .saturating_mul(factor)
        || r.workspaces.get(&ws).copied().unwrap_or_default()
            >= usize::try_from(cfg.max_plugin_event_streams_per_workspace)
                .ok()?
                .saturating_mul(factor)
        || r.users.get(&(user, ws)).copied().unwrap_or_default() >= 4usize.saturating_mul(factor)
    {
        return None;
    }
    r.total = r.total.checked_add(1)?;
    let count = r.workspaces.entry(ws).or_default();
    *count = count.saturating_add(1);
    let count = r.users.entry((user, ws)).or_default();
    *count = count.saturating_add(1);
    drop(r);
    Some(Permit {
        registry: Arc::clone(registry),
        ws,
        user,
    })
}

struct Window {
    start: Instant,
    total: u16,
    bindings: HashMap<BindingId, u8>,
}
pub(crate) struct Hub {
    signals: broadcast::Sender<Signal>,
    streams: Arc<Mutex<Registry>>,
    bodies: Arc<Mutex<Registry>>,
    windows: Mutex<HashMap<Uuid, Window>>,
}
impl Default for Hub {
    fn default() -> Self {
        Self {
            signals: broadcast::channel(4096).0,
            streams: Arc::default(),
            bodies: Arc::default(),
            windows: Mutex::default(),
        }
    }
}
impl Hub {
    pub(crate) fn reset(&self) {
        let _ = self.signals.send(Signal::Reset(None, None, None));
    }
    fn burst(&self, ws: Uuid, key: BindingId, value: Value) -> Option<Signal> {
        let mut windows = self.windows.lock();
        windows.retain(|_, w| w.start.elapsed() < Duration::from_secs(2));
        let w = windows.entry(ws).or_insert_with(|| Window {
            start: Instant::now(),
            total: 0,
            bindings: HashMap::new(),
        });
        w.total = w.total.saturating_add(1);
        if w.total == 257 {
            return Some(Signal::Reset(Some(ws), None, None));
        }
        if w.total > 256 {
            return None;
        }
        let n = w.bindings.entry(key.clone()).or_default();
        *n = n.saturating_add(1);
        let count = *n;
        drop(windows);
        match count {
            1..=32 => Some(Signal::Event(ws, Arc::new(value))),
            33 => Some(Signal::Reset(Some(ws), Some(key), None)),
            _ => None,
        }
    }
    pub(crate) fn dispatch(&self, channel: &str, payload: &str) {
        if self.signals.receiver_count() == 0 {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        let Some(ws) = uuid(&v, "w") else {
            return;
        };
        let key = || Some((uuid(&v, "project_id")?, v.get("key")?.as_str()?.to_owned()));
        let signal = match channel {
            "sv_plugin_resync" => Some(Signal::Resync(ws, uuid(&v, "u"))),
            "sv_plugin_binding_changed" => key()
                .zip(v.get("generation").and_then(Value::as_i64))
                .map(|(k, g)| Signal::Binding(ws, k, g)),
            "sv_plugin_event" if v.get("overflow") == Some(&Value::Bool(true)) => {
                uuid(&v, "form").map(|f| Signal::Reset(Some(ws), None, Some(f)))
            }
            "sv_plugin_event" => key().and_then(|k| self.burst(ws, k, v)),
            _ => None,
        };
        if let Some(signal) = signal {
            let _ = self.signals.send(signal);
        }
    }
}
fn uuid(v: &Value, key: &str) -> Option<Uuid> {
    Uuid::parse_str(v.get(key)?.as_str()?).ok()
}
#[derive(Clone, Copy)]
enum End {
    Reauth,
    Revoked,
    Lagged,
    Shutdown,
}
fn frame(name: &str, data: &Value) -> Event {
    Event::default().event(name).data(data.to_string())
}
impl End {
    fn event(self) -> Option<Event> {
        match self {
            Self::Reauth => Some(frame("reauth", &json!({"reason":"token_expired"}))),
            Self::Revoked => Some(frame("revoked", &json!({"reason":"session"}))),
            Self::Lagged => Some(frame("lagged", &json!({}))),
            Self::Shutdown => None,
        }
    }
}

// The row version changes even when a user is removed and re-added between polls. A signed-out
// console session has no membership here, so its stream ends as `revoked`.
async fn membership(state: &AppState, claims: &JwtClaims, ws: Uuid, user: Uuid) -> Result<Option<String>, ApiError> {
    let session = crate::routes::auth::session_id(claims)?;
    let row = state
        .db
        .query_one(statement(
            "SELECT m.xmin::text AS version FROM workspace_members m JOIN users u ON u.id=m.user_id
         WHERE m.workspace_id=$1 AND u.id=$2 AND u.is_active AND u.entity_type='human' AND u.session_version=$3
           AND NOT EXISTS (SELECT 1 FROM console_sessions r WHERE r.session_id=$4::uuid AND r.revoked_at IS NOT NULL)",
            vec![ws.into(), user.into(), claims.sv.into(), session.into()],
        ))
        .await?;
    row.map(|r| r.try_get("", "version")).transpose().map_err(Into::into)
}

async fn boundary(state: &AppState, claims: &JwtClaims, ws: Uuid, user: Uuid, version: &str) -> Option<End> {
    if expired(claims) {
        return Some(End::Reauth);
    }
    match membership(state, claims, ws, user).await {
        Ok(Some(current)) if current == version => None,
        Ok(Some(_)) => Some(End::Lagged),
        _ => Some(End::Revoked),
    }
}

struct Pump {
    state: AppState,
    claims: JwtClaims,
    ws: Uuid,
    user: Uuid,
    membership: String,
    signals: broadcast::Receiver<Signal>,
    tx: mpsc::Sender<Signal>,
    shutdown: watch::Receiver<bool>,
}
impl Pump {
    async fn run(mut self) -> End {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let remaining = i64::try_from(self.claims.exp)
            .unwrap_or(i64::MAX)
            .saturating_sub(time::OffsetDateTime::now_utc().unix_timestamp());
        let expiry = tokio::time::sleep(Duration::from_secs(u64::try_from(remaining).unwrap_or_default()));
        tokio::pin!(expiry);
        loop {
            if *self.shutdown.borrow() {
                return End::Shutdown;
            }
            let signal = tokio::select! {
                biased;
                () = self.tx.closed() => return End::Shutdown,
                _ = self.shutdown.changed() => return End::Shutdown,
                () = &mut expiry => return End::Reauth,
                _ = tick.tick() => {
                    if let Some(end) = boundary(&self.state, &self.claims, self.ws, self.user, &self.membership).await {
                        return end;
                    }
                    continue;
                }
                received = self.signals.recv() => match received {
                    Ok(signal) if signal.relevant(self.ws, self.user) => signal,
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => return End::Lagged,
                    Err(broadcast::error::RecvError::Closed) => return End::Shutdown,
                }
            };
            if matches!(signal, Signal::Reset(None, None, None)) || self.tx.try_send(signal).is_err() {
                return End::Lagged;
            }
        }
    }
}

struct Delivery {
    state: AppState,
    claims: JwtClaims,
    user: Uuid,
    ws: Uuid,
    known: Scopes,
    membership: String,
    rx: mpsc::Receiver<Signal>,
    end: watch::Receiver<Option<End>>,
    _permit: Permit,
    done: bool,
}
impl Delivery {
    async fn render(&mut self, signal: Signal) -> Result<Option<Event>, ApiError> {
        if expired(&self.claims) {
            self.done = true;
            return Ok(End::Reauth.event());
        }
        match signal {
            Signal::Event(_, v) => {
                let Ok(item) = serde_json::from_value::<Tuple>(v.as_ref().clone()) else {
                    return Ok(None);
                };
                let by_me = uuid(&v, "actor") == Some(self.user);
                if by_me && v.get("notify_actor").and_then(Value::as_bool) != Some(true) {
                    return Ok(None);
                }
                let tx = snapshot(&self.state).await?;
                let allowed = viewer_may_receive(&tx, &self.claims, self.ws, &item).await?.is_some();
                tx.commit().await?;
                if !allowed {
                    return Ok(None);
                }
                let Some(mut data) = v.as_object().cloned() else {
                    return Ok(None);
                };
                for key in ["actor", "w", "notify_actor"] {
                    data.remove(key);
                }
                data.insert("by_me".into(), json!(by_me));
                Ok(Some(frame("plugin_event", &Value::Object(data))))
            }
            Signal::Binding(_, key, generation) => {
                let current = visible_scopes(&self.state, &self.claims, self.ws).await?;
                let announce = current.contains_key(&key) || self.known.contains_key(&key);
                if let Some(b) = current.into_iter().find(|(k, _)| *k == key).map(|(_, b)| b) {
                    self.known.insert(key.clone(), b);
                } else {
                    self.known.remove(&key);
                }
                Ok(announce.then(|| {
                    frame(
                        "bindings_changed",
                        &json!({"project_id":key.0,"key":key.1,"generation":generation}),
                    )
                }))
            }
            Signal::Reset(_, key, form) => {
                let current = visible_scopes(&self.state, &self.claims, self.ws).await?;
                let permitted = current
                    .iter()
                    .chain(&self.known)
                    .any(|(k, b)| key.as_ref().is_none_or(|x| x == k) && form.is_none_or(|f| b.contains(&f)));
                // A silent, unrelated overflow must not forget other formerly announced scopes.
                if permitted {
                    self.known = current;
                }
                Ok(permitted.then(|| frame("reset", &json!({}))))
            }
            Signal::Resync(..) => {
                self.known = visible_scopes(&self.state, &self.claims, self.ws).await?;
                Ok(Some(frame("resync", &json!({}))))
            }
        }
    }
    async fn next(mut self) -> Option<(Result<Event, Infallible>, Self)> {
        while !self.done {
            let end = *self.end.borrow_and_update();
            if let Some(end) = end {
                self.done = true;
                return Some((Ok(end.event()?), self));
            }
            tokio::select! {
                biased;
                _ = self.end.changed() => {},
                received = self.rx.recv() => {
                    let Some(signal) = received else { continue; };
                    let decision = self.render(signal).await;
                    if self.end.borrow().is_some() { continue; }
                    if let Some(end) = boundary(&self.state, &self.claims, self.ws, self.user, &self.membership).await {
                        self.done = true;
                        return Some((Ok(end.event()?), self));
                    }
                    if self.end.borrow().is_some() { continue; }
                    if expired(&self.claims) {
                        self.done = true;
                        return Some((Ok(End::Reauth.event()?), self));
                    }
                    match decision {
                        Ok(Some(event)) => return Some((Ok(event), self)),
                        Ok(None) => {},
                        Err(_) => {
                            self.done = true;
                            return Some((Ok(End::Revoked.event()?), self));
                        }
                    }
                }
            }
        }
        None
    }
}
pub async fn stream(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Extension(hub): Extension<Arc<HintHub>>,
    Path(ws): Path<Uuid>,
) -> Result<Response, ApiError> {
    let user = actor(&claims)?;
    super::super::enabled()?;
    super::super::require_extensions()?;
    let Some(version) = membership(&state, &claims, ws, user).await? else {
        return Ok(refusal(StatusCode::FORBIDDEN, "not_a_member"));
    };
    let limited = || refusal(StatusCode::TOO_MANY_REQUESTS, "stream_limit");
    let Some(body) = acquire(&hub.plugin.bodies, user, ws, 2) else {
        return Ok(limited());
    };
    let Some(permit) = acquire(&hub.plugin.streams, user, ws, 1) else {
        return Ok(limited());
    };
    let signals = hub.plugin.signals.subscribe();
    if !hub.ensure_listening(&state.db).await {
        return Ok(refusal(StatusCode::SERVICE_UNAVAILABLE, "listener_unavailable"));
    }
    let known = visible_scopes(&state, &claims, ws).await?;
    let (tx, rx) = mpsc::channel(64);
    let (stop, end) = watch::channel(None);
    let pump = Pump {
        state: state.clone(),
        claims: claims.clone(),
        ws,
        user,
        signals,
        membership: version.clone(),
        tx,
        shutdown: hub.plugin_shutdown(),
    };
    tokio::spawn(async move {
        let reason = pump.run().await;
        stop.send_replace(Some(reason));
        drop(permit);
    });
    let delivery = Delivery {
        state,
        claims,
        user,
        ws,
        known,
        membership: version,
        rx,
        end,
        _permit: body,
        done: false,
    };
    let mut response = Sse::new(futures_util::stream::unfold(delivery, Delivery::next))
        .keep_alive(KeepAlive::default().text("keep-alive"))
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}
