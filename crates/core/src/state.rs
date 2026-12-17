use crate::document::CaptureId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureMode {
    #[default]
    Rect,
    Fullscreen,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapturePrivacy {
    #[default]
    Standard,
    PrivateDeferred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipboardMode {
    #[default]
    Image,
    Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveTool {
    Select,
    #[default]
    Arrow,
    Text,
    Rect,
    Ellipse,
    Line,
    Freehand,
    Highlighter,
    StepBadge,
    Redaction,
    Crop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState {
    Idle,
    Countdown {
        seconds_left: u8,
        mode: CaptureMode,
        privacy: CapturePrivacy,
    },
    Capturing {
        mode: CaptureMode,
        privacy: CapturePrivacy,
    },
    FrozenOverlay {
        mode: CaptureMode,
        privacy: CapturePrivacy,
    },
    FloatingCard {
        capture_id: CaptureId,
    },
    Editor {
        capture_id: CaptureId,
        tool: ActiveTool,
    },
    EditorPrivateDeferred {
        capture_id: CaptureId,
        tool: ActiveTool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateMachine {
    pub app: AppState,
    pub history_open: bool,
    pub clipboard_mode: ClipboardMode,
    pub last_clipboard_seq: u32,
}

impl Default for StateMachine {
    fn default() -> Self {
        Self {
            app: AppState::Idle,
            history_open: false,
            clipboard_mode: ClipboardMode::Image,
            last_clipboard_seq: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateEvent {
    HotkeyPressed {
        mode: CaptureMode,
        privacy: CapturePrivacy,
    },
    StartTimer {
        seconds: u8,
        mode: CaptureMode,
        privacy: CapturePrivacy,
    },
    CountdownTick,
    CancelRequested,
    CaptureReady,
    CaptureFailed,
    SelectionConfirmed {
        capture_id: CaptureId,
        force_private_deferred: bool,
    },
    OpenEditor {
        capture_id: CaptureId,
    },
    OpenFromHistory {
        capture_id: CaptureId,
    },
    ToggleHistory,
    SelectTool(ActiveTool),
    ConfirmPrivateExport,
    EditorClosed,
    FloatingCardDismissed,
    ClipboardImageUpdated {
        seq: u32,
    },
    ClipboardPathCopied {
        seq: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateAction {
    StartCountdownWindow {
        seconds: u8,
    },
    CloseCountdownWindow,
    BeginDxgiCapture {
        mode: CaptureMode,
        privacy: CapturePrivacy,
    },
    ShowFrozenOverlay,
    CloseFrozenOverlay,
    PublishStandardCapture {
        capture_id: CaptureId,
    },
    ShowFloatingCard {
        capture_id: CaptureId,
    },
    HideFloatingCard,
    OpenEditorWindow {
        capture_id: CaptureId,
        private_deferred: bool,
    },
    CloseEditorWindow,
    DispatchAsyncEditorSnapshot {
        capture_id: CaptureId,
    },
    DiscardPrivateSession {
        capture_id: CaptureId,
    },
    CommitPrivateSession {
        capture_id: CaptureId,
    },
    ShowHistoryWindow,
    HideHistoryWindow,
}

pub fn transition(machine: &StateMachine, event: StateEvent) -> (StateMachine, Vec<StateAction>) {
    let mut next = machine.clone();
    let mut actions = Vec::new();

    match event {
        StateEvent::ToggleHistory => {
            next.history_open = !next.history_open;
            if next.history_open {
                actions.push(StateAction::ShowHistoryWindow);
            } else {
                actions.push(StateAction::HideHistoryWindow);
            }
        }
        StateEvent::ClipboardImageUpdated { seq } => {
            next.clipboard_mode = ClipboardMode::Image;
            next.last_clipboard_seq = seq;
        }
        StateEvent::ClipboardPathCopied { seq } => {
            next.clipboard_mode = ClipboardMode::Path;
            next.last_clipboard_seq = seq;
        }
        StateEvent::OpenFromHistory { capture_id } => {
            next.last_clipboard_seq = 0;
            if matches!(next.app, AppState::FloatingCard { .. }) {
                actions.push(StateAction::HideFloatingCard);
            } else if let AppState::EditorPrivateDeferred {
                capture_id: prev, ..
            } = next.app
            {
                actions.push(StateAction::DiscardPrivateSession { capture_id: prev });
                actions.push(StateAction::CloseEditorWindow);
            } else if let AppState::Editor {
                capture_id: prev, ..
            } = next.app
            {
                actions.push(StateAction::DispatchAsyncEditorSnapshot { capture_id: prev });
                actions.push(StateAction::CloseEditorWindow);
            }
            next.app = AppState::Editor {
                capture_id,
                tool: ActiveTool::Arrow,
            };
            actions.push(StateAction::OpenEditorWindow {
                capture_id,
                private_deferred: false,
            });
        }
        StateEvent::StartTimer {
            seconds,
            mode,
            privacy,
        } => match next.app {
            AppState::FrozenOverlay { .. } => {
                actions.push(StateAction::CloseFrozenOverlay);
                next.app = AppState::Countdown {
                    seconds_left: seconds.max(1),
                    mode,
                    privacy,
                };
                actions.push(StateAction::StartCountdownWindow {
                    seconds: seconds.max(1),
                });
            }
            AppState::Idle | AppState::FloatingCard { .. } => {
                if matches!(next.app, AppState::FloatingCard { .. }) {
                    actions.push(StateAction::HideFloatingCard);
                }
                next.app = AppState::Countdown {
                    seconds_left: seconds.max(1),
                    mode,
                    privacy,
                };
                actions.push(StateAction::StartCountdownWindow {
                    seconds: seconds.max(1),
                });
            }
            _ => {}
        },
        StateEvent::CountdownTick => {
            if let AppState::Countdown {
                seconds_left,
                mode,
                privacy,
            } = next.app
            {
                if seconds_left <= 1 {
                    actions.push(StateAction::CloseCountdownWindow);
                    next.app = AppState::Capturing { mode, privacy };
                    actions.push(StateAction::BeginDxgiCapture { mode, privacy });
                } else {
                    next.app = AppState::Countdown {
                        seconds_left: seconds_left - 1,
                        mode,
                        privacy,
                    };
                }
            }
        }
        StateEvent::HotkeyPressed { mode, privacy } => match next.app {
            AppState::Idle => {
                next.app = AppState::Capturing { mode, privacy };
                actions.push(StateAction::BeginDxgiCapture { mode, privacy });
            }
            AppState::Countdown { .. } => {
                actions.push(StateAction::CloseCountdownWindow);
                next.app = AppState::Idle;
            }
            AppState::Capturing { .. } => {
                // Ignore re-entrant hotkey while DXGI acquisition is in flight
            }
            AppState::FrozenOverlay { .. } => {
                actions.push(StateAction::CloseFrozenOverlay);
                next.app = AppState::Idle;
            }
            AppState::FloatingCard { .. } => {
                actions.push(StateAction::HideFloatingCard);
                next.app = AppState::Capturing { mode, privacy };
                actions.push(StateAction::BeginDxgiCapture { mode, privacy });
            }
            AppState::Editor { capture_id, .. } => {
                actions.push(StateAction::DispatchAsyncEditorSnapshot { capture_id });
                actions.push(StateAction::CloseEditorWindow);
                next.app = AppState::Capturing { mode, privacy };
                actions.push(StateAction::BeginDxgiCapture { mode, privacy });
            }
            AppState::EditorPrivateDeferred { capture_id, .. } => {
                actions.push(StateAction::DiscardPrivateSession { capture_id });
                actions.push(StateAction::CloseEditorWindow);
                next.app = AppState::Capturing { mode, privacy };
                actions.push(StateAction::BeginDxgiCapture { mode, privacy });
            }
        },
        StateEvent::CancelRequested => match next.app {
            AppState::Countdown { .. } => {
                actions.push(StateAction::CloseCountdownWindow);
                next.app = AppState::Idle;
            }
            AppState::FrozenOverlay { .. } => {
                actions.push(StateAction::CloseFrozenOverlay);
                next.app = AppState::Idle;
            }
            AppState::FloatingCard { .. } => {
                actions.push(StateAction::HideFloatingCard);
                next.app = AppState::Idle;
            }
            AppState::Editor { capture_id, .. } => {
                actions.push(StateAction::DispatchAsyncEditorSnapshot { capture_id });
                actions.push(StateAction::CloseEditorWindow);
                next.app = AppState::Idle;
            }
            AppState::EditorPrivateDeferred { capture_id, .. } => {
                actions.push(StateAction::DiscardPrivateSession { capture_id });
                actions.push(StateAction::CloseEditorWindow);
                next.app = AppState::Idle;
            }
            AppState::Idle | AppState::Capturing { .. } => {}
        },
        StateEvent::CaptureReady => {
            if let AppState::Capturing { mode, privacy } = next.app {
                next.app = AppState::FrozenOverlay { mode, privacy };
                actions.push(StateAction::ShowFrozenOverlay);
            }
        }
        StateEvent::CaptureFailed => {
            if matches!(next.app, AppState::Capturing { .. }) {
                next.app = AppState::Idle;
            }
        }
        StateEvent::SelectionConfirmed {
            capture_id,
            force_private_deferred,
        } => {
            if let AppState::FrozenOverlay { privacy, .. } = next.app {
                actions.push(StateAction::CloseFrozenOverlay);
                let is_private =
                    force_private_deferred || privacy == CapturePrivacy::PrivateDeferred;
                if is_private {
                    next.app = AppState::EditorPrivateDeferred {
                        capture_id,
                        tool: ActiveTool::Redaction,
                    };
                    actions.push(StateAction::OpenEditorWindow {
                        capture_id,
                        private_deferred: true,
                    });
                } else {
                    next.app = AppState::FloatingCard { capture_id };
                    actions.push(StateAction::PublishStandardCapture { capture_id });
                    actions.push(StateAction::ShowFloatingCard { capture_id });
                }
            }
        }
        StateEvent::OpenEditor { capture_id } => {
            if matches!(next.app, AppState::FloatingCard { .. }) {
                actions.push(StateAction::HideFloatingCard);
                next.app = AppState::Editor {
                    capture_id,
                    tool: ActiveTool::Arrow,
                };
                actions.push(StateAction::OpenEditorWindow {
                    capture_id,
                    private_deferred: false,
                });
            }
        }
        StateEvent::SelectTool(tool) => match next.app {
            AppState::Editor { capture_id, .. } => {
                next.app = AppState::Editor { capture_id, tool };
            }
            AppState::EditorPrivateDeferred { capture_id, .. } => {
                next.app = AppState::EditorPrivateDeferred { capture_id, tool };
            }
            _ => {}
        },
        StateEvent::ConfirmPrivateExport => {
            if let AppState::EditorPrivateDeferred { capture_id, tool } = next.app {
                actions.push(StateAction::CommitPrivateSession { capture_id });
                next.app = AppState::Editor { capture_id, tool };
            }
        }
        StateEvent::EditorClosed => match next.app {
            AppState::Editor { .. } => {
                actions.push(StateAction::CloseEditorWindow);
                next.app = AppState::Idle;
            }
            AppState::EditorPrivateDeferred { capture_id, .. } => {
                actions.push(StateAction::DiscardPrivateSession { capture_id });
                actions.push(StateAction::CloseEditorWindow);
                next.app = AppState::Idle;
            }
            _ => {}
        },
        StateEvent::FloatingCardDismissed => {
            if matches!(next.app, AppState::FloatingCard { .. }) {
                actions.push(StateAction::HideFloatingCard);
                next.app = AppState::Idle;
            }
        }
    }

    (next, actions)
}
