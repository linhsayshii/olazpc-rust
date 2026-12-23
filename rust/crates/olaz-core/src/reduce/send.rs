//! Pure U5 reducer for sending text messages and core-window `markRead` (send/seen/E2EE boundary).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use olaz_api::{LinkCard, SendStickerParams, SendTextParams};
use olaz_wire::{
    Availability, ChatMessage, DeleteMode, Kind, Mention, MessageMenu, Quote, StarMode, Status,
    TextStyle, encode_chat_message, is_group_id, quote_body, text_properties_json,
    web_link_sanitized,
};

use crate::changes::DirtyKey;
use crate::conversations::{MessagePreviewInput, message_preview_label};
use crate::effect::{Effect, HostCall, OpResult, StoreOp};
use crate::input::{Command, E2eeQuoteArg, Input, SeenTarget, StickerSendError};
use crate::messages::{WindowChange, is_valid_url_str, to_db_stored};
use crate::reduce::{ReduceOutput, conversations};
use crate::state::CoreState;
use crate::stickers::{CardActionOutcome, StickerEntry};

/// How a send transaction reports completion when its done input arrives.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SendCompletion {
    None,
    Op(u64),
    Forward(u64),
}

/// Distinguishes text vs sticker sends sharing the U5 send pipeline.
#[derive(Clone, PartialEq)]
enum SendKind {
    Text,
    Sticker {
        sticker: StickerEntry,
        had_window_before: bool,
    },
}

/// In-flight text or sticker send transaction tracked until its completion arrives.
#[derive(Clone, PartialEq)]
struct PendingSend {
    completion: SendCompletion,
    conv_id: String,
    cli_id: String,
    optimistic: ChatMessage,
    kind: SendKind,
}

/// Core-owned U5 send state (`e2ee_threads`, per-conversation auto-delete TTL, in-flight sends).
#[derive(Clone, Default)]
pub struct SendState {
    pub e2ee_threads: BTreeSet<String>,
    /// True once persisted `e2eeThreadsV1` have been hydrated (either via `SetE2eeThreads`
    /// with non-empty threads or via `MediaE2eeThreadsLoaded` on cold start).
    pub e2ee_threads_loaded: bool,
    pub auto_delete_ttl_ms: BTreeMap<String, i64>,
    /// Last message each conversation's seen receipt was sent for: opening a chat marks it read
    /// several times within a second, and the official client queues these (`ack_seen.queue_delay`).
    pub seen_sent: BTreeMap<String, String>,
    in_flight: BTreeMap<u64, PendingSend>,
    next_send_id: u64,
}

impl SendState {
    pub(crate) fn alloc_send_id(&mut self) -> u64 {
        self.next_send_id = self.next_send_id.saturating_add(1);
        self.next_send_id
    }

    #[must_use]
    pub fn auto_delete_ttl(&self, conv_id: &str) -> i64 {
        self.auto_delete_ttl_ms.get(conv_id).copied().unwrap_or(0)
    }

    /// Resets session-scoped send state on logout/expiry and fails any in-flight send ops.
    pub(crate) fn reset(&mut self, out: &mut ReduceOutput) {
        self.e2ee_threads.clear();
        self.e2ee_threads_loaded = false;
        self.auto_delete_ttl_ms.clear();
        let pending = std::mem::take(&mut self.in_flight);
        for (_, send) in pending {
            if let SendCompletion::Op(op_id) = send.completion {
                let result = match send.kind {
                    SendKind::Text => OpResult::Bool(false),
                    SendKind::Sticker { .. } => {
                        OpResult::CardActionOutcome(CardActionOutcome::Failed(
                            "Không gửi được sticker. Hãy thử lại.".to_owned(),
                        ))
                    }
                };
                complete_op(Some(op_id), result, false, out);
            }
        }
    }
}

impl fmt::Debug for SendState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendState")
            .field("e2ee_threads_count", &self.e2ee_threads.len())
            .field("auto_delete_count", &self.auto_delete_ttl_ms.len())
            .field("in_flight_count", &self.in_flight.len())
            .finish()
    }
}

/// Reduces a U5 send / mark-read [`Input`].
pub(crate) fn reduce_send(state: &mut CoreState, input: Input, out: &mut ReduceOutput) {
    match input {
        Input::Command(cmd) => reduce_command(state, cmd, None, out),
        Input::OpRequest { op_id, cmd } => reduce_command(state, cmd, Some(op_id), out),
        Input::SendTextDone { send_id, result } => {
            finish_send(state, send_id, result.map_err(StickerSendError::Api), out);
        }
        Input::SendStickerDone { send_id, result } => {
            finish_send(state, send_id, result, out);
        }
        _ => {}
    }
}

fn reduce_command(state: &mut CoreState, cmd: Command, op_id: Option<u64>, out: &mut ReduceOutput) {
    match cmd {
        Command::SendText {
            conv_id,
            text,
            quote_id,
            mentions,
            styles,
            urgency,
            client_id,
            now_ms,
            is_e2ee,
            ttl_ms,
            link,
        } => start_send_text(
            state,
            SendTextRequest {
                conv_id,
                text,
                quote_id,
                mentions,
                styles,
                urgency,
                client_id,
                now_ms,
                is_e2ee_override: is_e2ee,
                ttl_ms_override: ttl_ms,
                link,
                completion: op_id.map_or(SendCompletion::None, SendCompletion::Op),
            },
            out,
        ),
        Command::SendSticker {
            conv_id,
            sticker,
            client_id,
            now_ms,
            is_e2ee,
            ..
        } => reduce_send_sticker(
            state,
            SendStickerRequest {
                conv_id,
                sticker,
                client_id,
                now_ms,
                is_e2ee_override: is_e2ee,
                op_id,
            },
            out,
        ),
        Command::MarkRead { id } => {
            let my_uid = state
                .session
                .profile
                .as_ref()
                .map(|p| p.user_id.clone())
                .unwrap_or_default();
            let seen_target = state
                .messages
                .seen_target_for(&id)
                .map(|t| SeenTarget { my_uid, ..t });
            conversations::mark_conversation_read(state, id, seen_target, op_id, out);
        }
        Command::SetE2eeThreads(threads) => {
            if !threads.is_empty() {
                state.send.e2ee_threads_loaded = true;
            }
            state.send.e2ee_threads = threads;
            complete_op(op_id, OpResult::Unit, false, out);
        }
        Command::SetAutoDeleteTtl { conv_id, ttl_ms } => {
            if ttl_ms > 0 {
                state
                    .send
                    .auto_delete_ttl_ms
                    .insert(conv_id.clone(), ttl_ms);
                state
                    .actions
                    .auto_delete
                    .get_or_insert_with(std::collections::BTreeMap::new)
                    .insert(conv_id, ttl_ms);
            } else {
                state.send.auto_delete_ttl_ms.remove(&conv_id);
                if let Some(map) = state.actions.auto_delete.as_mut() {
                    map.remove(&conv_id);
                }
            }
            complete_op(op_id, OpResult::Unit, false, out);
        }
        _ => {}
    }
}

pub(crate) struct SendTextRequest {
    pub conv_id: String,
    pub text: String,
    pub quote_id: Option<String>,
    pub mentions: Vec<Mention>,
    pub styles: Vec<TextStyle>,
    pub urgency: i64,
    pub client_id: i64,
    pub now_ms: i64,
    pub is_e2ee_override: Option<bool>,
    pub ttl_ms_override: Option<i64>,
    pub link: Option<LinkCard>,
    pub completion: SendCompletion,
}

pub(crate) fn start_send_text(state: &mut CoreState, req: SendTextRequest, out: &mut ReduceOutput) {
    if (req.text.trim().is_empty() && req.link.is_none()) || req.conv_id.is_empty() {
        finish_send_completion(state, req.completion, false, false, out);
        return;
    }

    state.typing.reset_outgoing(&req.conv_id);

    let quote = req.quote_id.as_deref().and_then(|qid| {
        state
            .messages
            .windows
            .get(&req.conv_id)?
            .iter()
            .find(|m| m.id == qid)
            .cloned()
    });

    let cli_id = req.client_id.to_string();
    let my_uid = state
        .session
        .profile
        .as_ref()
        .map_or_else(String::new, |p| p.user_id.clone());
    let my_name = state
        .session
        .profile
        .as_ref()
        .map_or_else(|| "Bạn".to_owned(), |p| p.display_name.clone());
    let my_avatar = state
        .session
        .profile
        .as_ref()
        .and_then(|p| p.avatar.clone())
        .filter(|s| is_valid_url_str(s));

    let quote_block = quote.as_ref().map(|q| Quote {
        sender_name: if q.is_mine {
            "Bạn".to_owned()
        } else {
            q.sender_name.clone()
        },
        text: message_preview_label(q),
        msg_id: q.id.clone(),
        cli_msg_id: q.client_id.clone(),
    });

    let is_grp = is_group_id(&req.conv_id);
    let is_e2ee = if is_grp {
        false
    } else {
        req.is_e2ee_override
            .unwrap_or_else(|| state.send.e2ee_threads.contains(&req.conv_id))
    };

    let effective_styles = if is_e2ee { Vec::new() } else { req.styles };
    let ttl_ms = req
        .ttl_ms_override
        .unwrap_or_else(|| state.send.auto_delete_ttl(&req.conv_id));
    let effective_urgency = if is_e2ee { 0 } else { req.urgency };

    let is_self = state.session.self_conversation_id.as_deref() == Some(req.conv_id.as_str());
    let optimistic = ChatMessage {
        id: cli_id.clone(),
        conversation_id: req.conv_id.clone(),
        sender_id: my_uid,
        sender_name: my_name,
        sender_avatar: my_avatar,
        is_mine: true,
        kind: req.link.as_ref().map_or(Kind::Text, link_kind),
        // The server sends the link back as the text when nothing was typed.
        text: match &req.link {
            Some(card) if req.text.trim().is_empty() => card.href.clone(),
            _ => req.text.clone(),
        },
        date_ms: req.now_ms,
        status: Status::Sending,
        quote: quote_block,
        reactions: Vec::new(),
        is_e2ee,
        mentions: req.mentions.clone(),
        card_buttons: Vec::new(),
        suggests_stickers: false,
        menu: MessageMenu {
            forward: Availability::Available,
            recall: !is_self,
            delete: Some(if is_self {
                DeleteMode::Plain
            } else {
                DeleteMode::ForMe
            }),
            pin: is_grp && !is_self,
            star: Some(StarMode::Star),
            starred: false,
            pinned: false,
            is_protected: false,
        },
        fallback_urls: Vec::new(),
        client_id: cli_id.clone(),
        text_styles: effective_styles.clone(),
        ttl_ms,
        urgency: effective_urgency,
    };

    let send_id = enqueue_optimistic_send(
        state,
        req.conv_id.clone(),
        cli_id.clone(),
        optimistic,
        SendKind::Text,
        req.completion,
        out,
    );

    let quoted = quote.as_ref().map(|q| (q, quote_body(q)));
    if is_e2ee {
        let quote_arg = quoted.map(|(q, body)| E2eeQuoteArg {
            msg_id: q.id.clone(),
            cli_msg_id: q.client_id.clone(),
            sender_id: q.sender_id.clone(),
            sender_name: q.sender_name.clone(),
            text: body.text.clone(),
            ts_ms: q.date_ms,
            msg_type: body.msg_type,
            attach: body.attach.clone(),
            ttl_ms: q.ttl_ms,
        });
        out.effects.push(Effect::Host(HostCall::SendE2eeText {
            send_id,
            conv_id: req.conv_id,
            text: req.text,
            client_id: cli_id,
            quote: quote_arg,
            link: req.link,
        }));
    } else {
        let params = SendTextParams {
            conv_id: req.conv_id,
            text: req.text,
            cli_msg_id: cli_id,
            quote_msg_id: quote.as_ref().map(|q| q.id.clone()),
            quote_cli_msg_id: quote.as_ref().map(|q| q.client_id.clone()),
            quote_owner_id: quote.as_ref().map(|q| q.sender_id.clone()),
            quote_text: quoted.as_ref().map(|(_, body)| body.text.clone()),
            quote_ts_ms: quote.as_ref().map(|q| q.date_ms),
            quote_type: quoted.as_ref().map(|(_, body)| body.msg_type),
            quote_ttl_ms: quote.as_ref().map_or(0, |q| q.ttl_ms),
            quote_attach: quoted.and_then(|(_, body)| body.attach),
            mentions: req.mentions,
            text_properties: text_properties_json(&effective_styles),
            ttl: ttl_ms,
            urgency: effective_urgency,
        };
        out.effects.push(Effect::SendTextApi {
            send_id,
            params,
            link: req.link,
        });
    }
}

fn link_kind(card: &LinkCard) -> Kind {
    let url = |s: &str| Some(s.to_owned()).filter(|s| is_valid_url_str(s));
    Kind::Link {
        title: if card.title.is_empty() {
            card.href.clone()
        } else {
            card.title.clone()
        },
        url: web_link_sanitized(url(&card.href)),
        thumbnail: url(&card.thumb),
        description: card.desc.clone(),
        source: card.src.clone(),
    }
}

struct SendStickerRequest {
    conv_id: String,
    sticker: StickerEntry,
    client_id: i64,
    now_ms: i64,
    is_e2ee_override: Option<bool>,
    op_id: Option<u64>,
}

fn reduce_send_sticker(state: &mut CoreState, req: SendStickerRequest, out: &mut ReduceOutput) {
    let cli_id = req.client_id.to_string();
    let my_uid = state
        .session
        .profile
        .as_ref()
        .map_or_else(String::new, |p| p.user_id.clone());
    let my_name = state
        .session
        .profile
        .as_ref()
        .map_or_else(|| "Bạn".to_owned(), |p| p.display_name.clone());
    let my_avatar = state
        .session
        .profile
        .as_ref()
        .and_then(|p| p.avatar.clone())
        .filter(|s| is_valid_url_str(s));

    let is_grp = is_group_id(&req.conv_id);
    let is_e2ee = if is_grp {
        false
    } else {
        req.is_e2ee_override
            .unwrap_or_else(|| state.send.e2ee_threads.contains(&req.conv_id))
    };
    let is_self = state.session.self_conversation_id.as_deref() == Some(req.conv_id.as_str());
    let had_window_before = state.messages.windows.contains_key(&req.conv_id);
    let ttl_ms = state.send.auto_delete_ttl(&req.conv_id);

    let optimistic = ChatMessage {
        id: cli_id.clone(),
        conversation_id: req.conv_id.clone(),
        sender_id: my_uid,
        sender_name: my_name,
        sender_avatar: my_avatar,
        is_mine: true,
        kind: Kind::Sticker {
            url: Some(req.sticker.url.clone()),
        },
        text: "[Sticker]".to_owned(),
        date_ms: req.now_ms,
        status: Status::Sending,
        quote: None,
        reactions: Vec::new(),
        is_e2ee,
        mentions: Vec::new(),
        card_buttons: Vec::new(),
        suggests_stickers: false,
        menu: MessageMenu {
            forward: Availability::Available,
            recall: !is_self,
            delete: Some(if is_self {
                DeleteMode::Plain
            } else {
                DeleteMode::ForMe
            }),
            pin: false,
            star: Some(StarMode::Star),
            starred: false,
            pinned: false,
            is_protected: false,
        },
        fallback_urls: Vec::new(),
        client_id: cli_id.clone(),
        text_styles: Vec::new(),
        ttl_ms,
        urgency: 0,
    };

    let cate_id = req.sticker.cate_id;
    let sticker_id = req.sticker.sticker_id;
    let send_id = enqueue_optimistic_send(
        state,
        req.conv_id.clone(),
        cli_id.clone(),
        optimistic,
        SendKind::Sticker {
            sticker: req.sticker,
            had_window_before,
        },
        req.op_id.map_or(SendCompletion::None, SendCompletion::Op),
        out,
    );

    if is_e2ee {
        out.effects.push(Effect::Host(HostCall::SendE2eeSticker {
            send_id,
            conv_id: req.conv_id,
            cate_id,
            sticker_id,
            client_id: cli_id,
        }));
    } else {
        out.effects.push(Effect::SendStickerApi {
            send_id,
            params: SendStickerParams {
                conv_id: req.conv_id,
                cate_id,
                sticker_id,
                sticker_type: 7,
                client_id: Some(req.client_id),
                ttl_ms,
            },
        });
    }
}

/// Shared U5 optimistic enqueue step used by both `send_text` and `send_sticker`.
fn enqueue_optimistic_send(
    state: &mut CoreState,
    conv_id: String,
    cli_id: String,
    optimistic: ChatMessage,
    kind: SendKind,
    completion: SendCompletion,
    out: &mut ReduceOutput,
) -> u64 {
    let snap = state.identity_snapshot();
    if matches!(
        state
            .messages
            .merge_message(optimistic.clone(), None, &snap),
        WindowChange::Changed(_)
    ) {
        out.dirty.insert(DirtyKey::Messages);
    }

    let send_id = state.send.alloc_send_id();
    state.send.in_flight.insert(
        send_id,
        PendingSend {
            completion,
            conv_id,
            cli_id,
            optimistic,
            kind,
        },
    );
    send_id
}

/// Official `BankParser` after a text is sent: when the server enables it (`bank_parser`), an account named in the
/// text (no link, @mentions cut out) goes to `/api/transfer/card` and the server posts the bank card with its QR.
fn submit_parsed_bank_card(
    state: &CoreState,
    msg: &ChatMessage,
    cli_msg_id: &str,
    ts_ms: i64,
    out: &mut ReduceOutput,
) {
    let (enable, enable_e2ee) = state.session.bank_parser;
    if !enable || (msg.is_e2ee && !enable_e2ee) || crate::bank_parser::has_link(&msg.text) {
        return;
    }
    let text = crate::bank_parser::without_mentions(&msg.text, &msg.mentions);
    if let Some(found) = crate::bank_parser::parse(&text) {
        out.effects.push(Effect::EngineLog(
            "bankparser: account found, submitting card".to_owned(),
        ));
        out.effects.push(Effect::SubmitParsedBankCardApi {
            conv_id: msg.conversation_id.clone(),
            bin: found.bin,
            number: found.number,
            cli_msg_id: cli_msg_id.to_owned(),
            ts_ms,
        });
    }
}

/// Shared U5 send completion path for both `send_text` and `send_sticker`.
fn finish_send(
    state: &mut CoreState,
    send_id: u64,
    result: Result<olaz_api::SendMessageResult, StickerSendError>,
    out: &mut ReduceOutput,
) {
    let Some(mut pending) = state.send.in_flight.remove(&send_id) else {
        return;
    };

    // The answer got lost but the WS echo shows the server has the message: it was sent. Reporting a
    // failure would give the text back to the composer, to be sent a second time.
    let result = result.or_else(|err| {
        let echoed = state
            .messages
            .windows
            .get(&pending.conv_id)
            .and_then(|list| {
                list.iter()
                    .find(|m| m.client_id == pending.cli_id && m.id != pending.cli_id)
            });
        echoed
            .map(|m| olaz_api::SendMessageResult {
                msg_id: m.id.clone(),
                cli_msg_id: pending.cli_id.clone(),
                ts_ms: m.date_ms,
            })
            .ok_or(err)
    });

    match result {
        Ok(res) => {
            let final_cli_id = if res.cli_msg_id.is_empty() {
                pending.cli_id.clone()
            } else {
                res.cli_msg_id
            };
            let parsed = match pending.completion {
                SendCompletion::Forward(id) => state.forward.parses_bank_account(id),
                _ => true,
            };
            if parsed && matches!(pending.optimistic.kind, Kind::Text) {
                let ts_ms = if res.ts_ms > 0 {
                    res.ts_ms
                } else {
                    pending.optimistic.date_ms
                };
                submit_parsed_bank_card(state, &pending.optimistic, &final_cli_id, ts_ms, out);
            }

            // If the HTTP reply carried no server msgId (`res.msg_id == cli_id`) and the WS echo
            // already delivered the server copy, keep the echoed row and drop any leftover optimistic.
            if res.msg_id == pending.cli_id
                && let Some(echoed) =
                    state
                        .messages
                        .windows
                        .get(&pending.conv_id)
                        .and_then(|list| {
                            list.iter()
                                .find(|m| m.client_id == final_cli_id && m.id != pending.cli_id)
                                .cloned()
                        })
            {
                if matches!(
                    state.messages.write_through_remove(
                        &pending.conv_id,
                        std::slice::from_ref(&pending.cli_id)
                    ),
                    WindowChange::Changed(_)
                ) {
                    out.dirty.insert(DirtyKey::Messages);
                }
                update_conversation_after_send(state, &echoed, out);
                complete_send_success(state, pending.completion, pending.kind, out);
                return;
            }

            pending.optimistic.id = res.msg_id;
            pending.optimistic.client_id = final_cli_id.clone();
            pending.optimistic.status = Status::Sent;

            if state.messages.windows.contains_key(&pending.conv_id) {
                let snap = state.identity_snapshot();
                if matches!(
                    state.messages.merge_message(
                        pending.optimistic.clone(),
                        Some(&pending.cli_id),
                        &snap
                    ),
                    WindowChange::Changed(_)
                ) {
                    out.dirty.insert(DirtyKey::Messages);
                }
            }

            if let Some(stored) = encode_chat_message(&pending.optimistic, &final_cli_id) {
                out.effects.push(Effect::Store(StoreOp::SaveMessages {
                    rows: vec![to_db_stored(&stored)],
                    preserve_existing_reactions: false,
                }));
            }
            update_conversation_after_send(state, &pending.optimistic, out);
            complete_send_success(state, pending.completion, pending.kind, out);
        }
        Err(err) => {
            if matches!(
                state
                    .messages
                    .write_through_remove(&pending.conv_id, std::slice::from_ref(&pending.cli_id)),
                WindowChange::Changed(_)
            ) {
                out.dirty.insert(DirtyKey::Messages);
            }
            match pending.kind {
                SendKind::Text => {
                    let err_msg = match err {
                        StickerSendError::Api(msg) => msg,
                        StickerSendError::E2eeFailed => String::new(),
                    };
                    if !err_msg.is_empty() {
                        out.effects
                            .push(Effect::EngineLog(format!("sendText failed: {err_msg}")));
                    }
                    finish_send_completion(state, pending.completion, false, false, out);
                }
                SendKind::Sticker {
                    had_window_before, ..
                } => {
                    if !had_window_before
                        && state
                            .messages
                            .windows
                            .get(&pending.conv_id)
                            .is_some_and(Vec::is_empty)
                    {
                        state.messages.windows.remove(&pending.conv_id);
                        out.dirty.insert(DirtyKey::Messages);
                    }
                    let outcome = match err {
                        StickerSendError::E2eeFailed => CardActionOutcome::Failed(
                            "Không gửi được sticker mã hóa đầu cuối.".to_owned(),
                        ),
                        StickerSendError::Api(err_msg) => {
                            if !err_msg.is_empty() {
                                out.effects.push(Effect::EngineLog(format!(
                                    "sendSticker failed: {err_msg}"
                                )));
                            }
                            CardActionOutcome::Failed(
                                "Không gửi được sticker. Hãy thử lại.".to_owned(),
                            )
                        }
                    };
                    if let SendCompletion::Op(op_id) = pending.completion {
                        complete_op(
                            Some(op_id),
                            OpResult::CardActionOutcome(outcome),
                            false,
                            out,
                        );
                    }
                }
            }
        }
    }
}

fn complete_send_success(
    state: &mut CoreState,
    completion: SendCompletion,
    kind: SendKind,
    out: &mut ReduceOutput,
) {
    match kind {
        SendKind::Text => {
            finish_send_completion(state, completion, true, true, out);
        }
        SendKind::Sticker { sticker, .. } => {
            out.effects
                .push(Effect::Store(StoreOp::SaveRecentSticker { sticker }));
            if let SendCompletion::Op(op_id) = completion {
                complete_op(
                    Some(op_id),
                    OpResult::CardActionOutcome(CardActionOutcome::Done),
                    true,
                    out,
                );
            }
        }
    }
}

fn finish_send_completion(
    state: &mut CoreState,
    completion: SendCompletion,
    ok: bool,
    after_store: bool,
    out: &mut ReduceOutput,
) {
    match completion {
        SendCompletion::None => {}
        SendCompletion::Op(op_id) => {
            complete_op(Some(op_id), OpResult::Bool(ok), after_store, out);
        }
        SendCompletion::Forward(forward_id) => {
            crate::reduce::forward::on_send_text_done(state, forward_id, ok, out);
        }
    }
}

pub(crate) fn update_conversation_after_send(
    state: &mut CoreState,
    msg: &ChatMessage,
    out: &mut ReduceOutput,
) {
    let preview = MessagePreviewInput::from_chat_message(msg);
    conversations::apply_message_preview_update(state, &preview, false, out);
}

fn complete_op(op_id: Option<u64>, result: OpResult, after_store: bool, out: &mut ReduceOutput) {
    if let Some(op_id) = op_id {
        out.effects.push(Effect::CompleteOp {
            op_id,
            result,
            after_store,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversations::{ConversationPreview, ConversationSummary};
    use crate::reduce::reduce;
    use crate::state::{Phase, Profile};

    fn ready_state() -> CoreState {
        let mut state = CoreState::default();
        state.session.phase = Phase::Ready;
        state.session.self_conversation_id = Some("9200001".to_owned());
        state.session.profile = Some(Profile {
            user_id: "2000001".to_owned(),
            display_name: "Alice".to_owned(),
            avatar: Some("https://cdn.example.invalid/me.jpg".to_owned()),
            phone: None,
        });
        state.conversations.conversations.push(ConversationSummary {
            id: "3000001".to_owned(),
            is_group: false,
            name: "Bob".to_owned(),
            avatar: None,
            pinned: false,
            members: 0,
            unread: 2,
            preview: Some(ConversationPreview {
                text: "Old".to_owned(),
                date_ms: Some(1_700_000_000_000),
                from_me: false,
            }),
        });
        state
    }

    #[test]
    fn empty_or_whitespace_returns_false_without_side_effects() {
        let mut state = ready_state();
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 1,
                cmd: Command::SendText {
                    conv_id: "3000001".to_owned(),
                    text: "   \n\t ".to_owned(),
                    quote_id: None,
                    mentions: Vec::new(),
                    styles: Vec::new(),
                    urgency: 0,
                    client_id: 0,
                    now_ms: 1_700_000_010_000,
                    is_e2ee: None,
                    ttl_ms: None,
                    link: None,
                },
            },
        );
        assert!(state.messages.windows.is_empty());
        assert!(out.dirty.is_empty());
        assert_eq!(out.effects.len(), 1);
        assert!(matches!(
            out.effects[0],
            Effect::CompleteOp {
                op_id: 1,
                result: OpResult::Bool(false),
                after_store: false
            }
        ));
    }

    /// Seen on Linux on 2026-12-23: writing first to somebody who is no friend named the chat after ourselves.
    #[test]
    fn a_chat_begun_by_our_own_message_is_named_after_the_peer() {
        let mut state = ready_state();
        let sent = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 7,
                cmd: Command::SendText {
                    conv_id: "3000009".to_owned(),
                    text: "Hello".to_owned(),
                    quote_id: None,
                    mentions: Vec::new(),
                    styles: Vec::new(),
                    urgency: 0,
                    client_id: 5_000_000_000_001,
                    now_ms: 1_700_000_010_000,
                    is_e2ee: None,
                    ttl_ms: None,
                    link: None,
                },
            },
        );
        let Effect::SendTextApi { send_id, .. } = &sent.effects[0] else {
            panic!("unexpected effect {:?}", sent.effects[0]);
        };
        let done = reduce(
            &mut state,
            Input::SendTextDone {
                send_id: *send_id,
                result: Ok(olaz_api::SendMessageResult {
                    msg_id: "9001001".to_owned(),
                    cli_msg_id: "5000000000001".to_owned(),
                    ts_ms: 1_700_000_010_500,
                }),
            },
        );
        let chat = |state: &CoreState| {
            let list = &state.conversations.conversations;
            let chat = list.iter().find(|c| c.id == "3000009");
            chat.map(|c| (c.name.clone(), c.avatar.clone()))
        };
        assert_eq!(chat(&state), Some(("Người dùng Zalo".to_owned(), None)));
        assert!(done.effects.iter().any(
            |e| matches!(e, Effect::FetchProfilesChunkApi { chunk, .. } if chunk == &["3000009"])
        ));

        // What an older version left behind: our own name and picture.
        for c in &mut state.conversations.conversations {
            if c.id == "3000009" {
                c.name = "Alice".to_owned();
                c.avatar = Some("https://cdn.example.invalid/me.jpg".to_owned());
            }
        }
        let missing = state
            .conversations
            .missing_name_uids(Some("9200001"), Some("Alice"));
        assert!(missing.contains(&"3000009".to_owned()));

        let row = serde_json::json!({
            "3000009": {"displayName": "Carol", "avatar": "https://cdn.example.invalid/carol.jpg"}
        });
        let named = reduce(
            &mut state,
            Input::ResolveNamesChunkDone {
                op_id: None,
                remaining_chunks: Vec::new(),
                profiles_map: row.as_object().cloned().unwrap_or_default(),
                profiles_cache_changed: false,
            },
        );
        let carol = "https://cdn.example.invalid/carol.jpg".to_owned();
        assert_eq!(chat(&state), Some(("Carol".to_owned(), Some(carol))));
        assert!(
            named
                .effects
                .iter()
                .any(|e| matches!(e, Effect::Store(StoreOp::SaveConversations(_))))
        );
    }

    #[test]
    fn plain_send_optimistic_then_ok_updates_window_store_and_preview() {
        let mut state = ready_state();
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 7,
                cmd: Command::SendText {
                    conv_id: "3000001".to_owned(),
                    text: "Hello Bob".to_owned(),
                    quote_id: None,
                    mentions: Vec::new(),
                    styles: vec![TextStyle {
                        start: 0,
                        len: 5,
                        st: "b".to_owned(),
                    }],
                    urgency: 1,
                    client_id: 5_000_000_000_001,
                    now_ms: 1_700_000_010_000,
                    is_e2ee: None,
                    ttl_ms: None,
                    link: None,
                },
            },
        );
        assert!(out.dirty.contains(&DirtyKey::Messages));
        let win = &state.messages.windows["3000001"];
        assert_eq!(win.len(), 1);
        assert_eq!(win[0].id, "5000000000001");
        assert_eq!(win[0].status, Status::Sending);
        assert_eq!(win[0].urgency, 1);
        assert_eq!(win[0].text_styles.len(), 1);
        let send_id = match &out.effects[0] {
            Effect::SendTextApi {
                send_id, params, ..
            } => {
                assert_eq!(params.cli_msg_id, "5000000000001");
                assert_eq!(params.urgency, 1);
                assert!(params.text_properties.is_some());
                *send_id
            }
            other => panic!("unexpected effect {other:?}"),
        };

        let done = reduce(
            &mut state,
            Input::SendTextDone {
                send_id,
                result: Ok(olaz_api::SendMessageResult {
                    msg_id: "9001001".to_owned(),
                    cli_msg_id: "5000000000001".to_owned(),
                    ts_ms: 1_700_000_010_500,
                }),
            },
        );
        assert!(done.dirty.contains(&DirtyKey::Messages));
        assert!(done.dirty.contains(&DirtyKey::Conversations));
        let win = &state.messages.windows["3000001"];
        assert_eq!(win.len(), 1);
        assert_eq!(win[0].id, "9001001");
        assert_eq!(win[0].status, Status::Sent);
        assert_eq!(win[0].date_ms, 1_700_000_010_000);
        assert_eq!(
            state.conversations.conversations[0]
                .preview
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("Hello Bob")
        );
        assert!(
            done.effects
                .iter()
                .any(|e| matches!(e, Effect::Store(StoreOp::SaveMessages { .. })))
        );
        assert!(done.effects.iter().any(|e| matches!(
            e,
            Effect::CompleteOp {
                op_id: 7,
                result: OpResult::Bool(true),
                after_store: true
            }
        )));
    }

    /// Official `BankParser`: only with the server's `bank_parser.enable`, after the send succeeds.
    #[test]
    fn sent_text_naming_an_account_submits_the_bank_card_when_enabled() {
        fn send(state: &mut CoreState) -> Vec<Effect> {
            let out = reduce(
                state,
                Input::OpRequest {
                    op_id: 3,
                    cmd: Command::SendText {
                        conv_id: "3000001".to_owned(),
                        text: "stk 0123456789 Vietcombank".to_owned(),
                        quote_id: None,
                        mentions: Vec::new(),
                        styles: Vec::new(),
                        urgency: 0,
                        client_id: 5_000_000_000_002,
                        now_ms: 1_700_000_010_000,
                        is_e2ee: None,
                        ttl_ms: None,
                        link: None,
                    },
                },
            );
            let Some(Effect::SendTextApi { send_id, .. }) = out.effects.first() else {
                panic!("no send")
            };
            reduce(
                state,
                Input::SendTextDone {
                    send_id: *send_id,
                    result: Ok(olaz_api::SendMessageResult {
                        msg_id: "9001002".to_owned(),
                        cli_msg_id: "5000000000002".to_owned(),
                        ts_ms: 1_700_000_010_500,
                    }),
                },
            )
            .effects
        }
        let mut state = ready_state();
        assert!(
            !send(&mut state)
                .iter()
                .any(|e| matches!(e, Effect::SubmitParsedBankCardApi { .. }))
        );
        state.session.bank_parser = (true, false);
        let effects = send(&mut state);
        let submit = effects.iter().find_map(|e| match e {
            Effect::SubmitParsedBankCardApi {
                conv_id,
                bin,
                number,
                cli_msg_id,
                ts_ms,
            } => Some((
                conv_id.as_str(),
                *bin,
                number.as_str(),
                cli_msg_id.as_str(),
                *ts_ms,
            )),
            _ => None,
        });
        assert_eq!(
            submit,
            Some((
                "3000001",
                970436,
                "0123456789",
                "5000000000002",
                1_700_000_010_500
            ))
        );
    }

    #[test]
    fn failed_send_removes_optimistic_and_logs() {
        let mut state = ready_state();
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 9,
                cmd: Command::SendText {
                    conv_id: "3000001".to_owned(),
                    text: "Will fail".to_owned(),
                    quote_id: None,
                    mentions: Vec::new(),
                    styles: Vec::new(),
                    urgency: 0,
                    client_id: 5_000_000_000_002,
                    now_ms: 1_700_000_020_000,
                    is_e2ee: None,
                    ttl_ms: None,
                    link: None,
                },
            },
        );
        let send_id = match &out.effects[0] {
            Effect::SendTextApi { send_id, .. } => *send_id,
            other => panic!("unexpected effect {other:?}"),
        };
        let done = reduce(
            &mut state,
            Input::SendTextDone {
                send_id,
                result: Err("Zalo error 112: Send failed".to_owned()),
            },
        );
        assert!(state.messages.windows["3000001"].is_empty());
        assert!(done.dirty.contains(&DirtyKey::Messages));
        assert!(done.effects.iter().any(|e| matches!(
            e,
            Effect::EngineLog(msg) if msg == "sendText failed: Zalo error 112: Send failed"
        )));
        assert!(done.effects.iter().any(|e| matches!(
            e,
            Effect::CompleteOp {
                op_id: 9,
                result: OpResult::Bool(false),
                after_store: false
            }
        )));
    }

    /// The HTTP answer was lost but the server's copy came over the WebSocket: the send succeeded.
    #[test]
    fn failed_reply_after_the_echo_counts_as_sent() {
        let mut state = ready_state();
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 12,
                cmd: Command::SendText {
                    conv_id: "3000001".to_owned(),
                    text: "Lost reply".to_owned(),
                    quote_id: None,
                    mentions: Vec::new(),
                    styles: Vec::new(),
                    urgency: 0,
                    client_id: 5_000_000_000_009,
                    now_ms: 1_700_000_090_000,
                    is_e2ee: None,
                    ttl_ms: None,
                    link: None,
                },
            },
        );
        let Some(Effect::SendTextApi { send_id, .. }) = out.effects.first() else {
            panic!("no send")
        };
        let mut echoed = state.messages.windows["3000001"][0].clone();
        echoed.id = "9009001".to_owned();
        echoed.status = Status::Sent;
        let snap = state.identity_snapshot();
        state
            .messages
            .merge_message(echoed, Some("5000000000009"), &snap);

        let done = reduce(
            &mut state,
            Input::SendTextDone {
                send_id: *send_id,
                result: Err("network error (Timeout): request timed out".to_owned()),
            },
        );
        let win = &state.messages.windows["3000001"];
        assert_eq!(win.len(), 1);
        assert_eq!(win[0].id, "9009001");
        assert_eq!(win[0].status, Status::Sent);
        assert!(done.effects.iter().any(|e| matches!(
            e,
            Effect::CompleteOp {
                op_id: 12,
                result: OpResult::Bool(true),
                ..
            }
        )));
    }

    #[test]
    fn a_reply_names_the_client_id_of_the_quoted_message() {
        let mut state = ready_state();
        let text = |op_id, quote_id: Option<&str>, client_id| Input::OpRequest {
            op_id,
            cmd: Command::SendText {
                conv_id: "3000001".to_owned(),
                text: "t".to_owned(),
                quote_id: quote_id.map(str::to_owned),
                mentions: Vec::new(),
                styles: Vec::new(),
                urgency: 0,
                client_id,
                now_ms: 1_700_000_090_000,
                is_e2ee: None,
                ttl_ms: None,
                link: None,
            },
        };
        reduce(&mut state, text(1, None, 5_000_000_000_001));
        let mut echoed = state.messages.windows["3000001"][0].clone();
        echoed.id = "9009001".to_owned();
        let snap = state.identity_snapshot();
        state
            .messages
            .merge_message(echoed, Some("5000000000001"), &snap);

        let out = reduce(&mut state, text(2, Some("9009001"), 5_000_000_000_002));
        let Some(Effect::SendTextApi { params, .. }) = out.effects.first() else {
            panic!("no send")
        };
        assert_eq!(params.quote_msg_id.as_deref(), Some("9009001"));
        assert_eq!(params.quote_cli_msg_id.as_deref(), Some("5000000000001"));
    }

    #[test]
    fn echo_first_reconciliation_keeps_echoed_copy_without_resave() {
        let mut state = ready_state();
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 11,
                cmd: Command::SendText {
                    conv_id: "3000001".to_owned(),
                    text: "Echo before reply".to_owned(),
                    quote_id: None,
                    mentions: Vec::new(),
                    styles: Vec::new(),
                    urgency: 0,
                    client_id: 5_000_000_000_008,
                    now_ms: 1_700_000_080_000,
                    is_e2ee: None,
                    ttl_ms: None,
                    link: None,
                },
            },
        );
        let send_id = match &out.effects[0] {
            Effect::SendTextApi { send_id, .. } => *send_id,
            other => panic!("unexpected effect {other:?}"),
        };

        // Simulate WS echo arriving before HTTP reply.
        let mut echoed = state.messages.windows["3000001"][0].clone();
        echoed.id = "9008001".to_owned();
        echoed.status = Status::Sent;
        echoed.date_ms = 1_700_000_080_500;
        let snap = state.identity_snapshot();
        state
            .messages
            .merge_message(echoed, Some("5000000000008"), &snap);

        // HTTP returns msg_id == cli_id.
        let done = reduce(
            &mut state,
            Input::SendTextDone {
                send_id,
                result: Ok(olaz_api::SendMessageResult {
                    msg_id: "5000000000008".to_owned(),
                    cli_msg_id: "5000000000008".to_owned(),
                    ts_ms: 1_700_000_080_600,
                }),
            },
        );
        let win = &state.messages.windows["3000001"];
        assert_eq!(win.len(), 1);
        assert_eq!(win[0].id, "9008001");
        assert_eq!(win[0].date_ms, 1_700_000_080_500);
        assert!(
            !done
                .effects
                .iter()
                .any(|e| matches!(e, Effect::Store(StoreOp::SaveMessages { .. })))
        );
        assert!(done.effects.iter().any(|e| matches!(
            e,
            Effect::CompleteOp {
                op_id: 11,
                result: OpResult::Bool(true),
                after_store: true
            }
        )));
    }

    #[test]
    fn e2ee_send_strips_styles_urgency_keeps_ttl_and_emits_host_call() {
        let mut state = ready_state();
        state.send.e2ee_threads.insert("3000001".to_owned());
        state
            .send
            .auto_delete_ttl_ms
            .insert("3000001".to_owned(), 86_400_000);
        let out = reduce(
            &mut state,
            Input::Command(Command::SendText {
                conv_id: "3000001".to_owned(),
                text: "Secret".to_owned(),
                quote_id: None,
                mentions: Vec::new(),
                styles: vec![TextStyle {
                    start: 0,
                    len: 6,
                    st: "b".to_owned(),
                }],
                urgency: 2,
                client_id: 5_000_000_000_010,
                now_ms: 1_700_000_100_000,
                is_e2ee: None,
                ttl_ms: None,
                link: None,
            }),
        );
        let win = &state.messages.windows["3000001"];
        assert!(win[0].is_e2ee);
        assert!(win[0].text_styles.is_empty());
        assert_eq!(win[0].ttl_ms, 86_400_000);
        assert_eq!(win[0].urgency, 0);
        assert!(matches!(
            &out.effects[0],
            Effect::Host(HostCall::SendE2eeText { conv_id, client_id, quote: None, .. })
                if conv_id == "3000001" && client_id == "5000000000010"
        ));
    }

    #[test]
    fn a_sticker_goes_out_with_the_auto_delete_lifetime() {
        let mut state = ready_state();
        state
            .send
            .auto_delete_ttl_ms
            .insert("3000001".to_owned(), 86_400_000);
        let mut out = ReduceOutput::default();
        reduce_send_sticker(
            &mut state,
            SendStickerRequest {
                conv_id: "3000001".to_owned(),
                sticker: StickerEntry {
                    cate_id: 1,
                    sticker_id: 7,
                    url: String::new(),
                    animation: None,
                },
                client_id: 5_000_000_000_012,
                now_ms: 1_700_000_100_000,
                is_e2ee_override: None,
                op_id: None,
            },
            &mut out,
        );
        assert_eq!(state.messages.windows["3000001"][0].ttl_ms, 86_400_000);
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::SendStickerApi { params, .. } if params.ttl_ms == 86_400_000
        )));
    }

    #[test]
    fn link_card_goes_out_with_or_without_text() {
        let send = |state: &mut CoreState, text: &str, client_id: i64| {
            reduce(
                state,
                Input::Command(Command::SendText {
                    conv_id: "3000001".to_owned(),
                    text: text.to_owned(),
                    quote_id: None,
                    mentions: Vec::new(),
                    styles: Vec::new(),
                    urgency: 0,
                    client_id,
                    now_ms: 1_700_000_100_000,
                    is_e2ee: None,
                    ttl_ms: None,
                    link: Some(LinkCard {
                        href: "https://a.vn/x".to_owned(),
                        title: "Trang A".to_owned(),
                        ..LinkCard::default()
                    }),
                }),
            )
        };
        let mut state = ready_state();
        let out = send(&mut state, "xem https://a.vn/x nhé", 1);
        assert!(matches!(
            &out.effects[0],
            Effect::SendTextApi { params, link: Some(_), .. } if params.text == "xem https://a.vn/x nhé"
        ));
        let out = send(&mut state, "", 2);
        assert!(matches!(
            &out.effects[0],
            Effect::SendTextApi { params, link: Some(_), .. } if params.text.is_empty()
        ));
        let win = &state.messages.windows["3000001"];
        assert_eq!(win[0].text, "xem https://a.vn/x nhé");
        assert_eq!(win[1].text, "https://a.vn/x");
        assert!(matches!(
            &win[1].kind,
            Kind::Link { title, url: Some(url), thumbnail: None, .. } if title == "Trang A" && url == "https://a.vn/x"
        ));

        state.send.e2ee_threads.insert("3000001".to_owned());
        let out = send(&mut state, "", 3);
        assert!(matches!(
            &out.effects[0],
            Effect::Host(HostCall::SendE2eeText { link: Some(_), .. })
        ));
    }

    #[test]
    fn mark_read_uses_core_window_seen_target() {
        let mut state = ready_state();
        let snap = state.identity_snapshot();
        state.messages.merge_message(
            ChatMessage {
                id: "8012001".to_owned(),
                conversation_id: "3000001".to_owned(),
                sender_id: "3000001".to_owned(),
                sender_name: "Bob".to_owned(),
                sender_avatar: None,
                is_mine: false,
                kind: Kind::Text,
                text: "Hi".to_owned(),
                date_ms: 1_700_000_120_000,
                status: Status::Sent,
                quote: None,
                reactions: Vec::new(),
                is_e2ee: false,
                mentions: Vec::new(),
                card_buttons: Vec::new(),
                suggests_stickers: false,
                menu: MessageMenu::default(),
                fallback_urls: Vec::new(),
                client_id: "c8012001".to_owned(),
                text_styles: Vec::new(),
                ttl_ms: 0,
                urgency: 0,
            },
            None,
            &snap,
        );
        let out = reduce(
            &mut state,
            Input::Command(Command::MarkRead {
                id: "3000001".to_owned(),
            }),
        );
        assert_eq!(state.conversations.conversations[0].unread, 0);
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::SendSeenApi(target)
                if target.conv_id == "3000001"
                    && target.msg_id == "8012001"
                    && target.cli_msg_id == "c8012001"
                    && target.ts_ms == 1_700_000_120_000
                    && target.msg_type == "webchat"
        )));
    }
}
