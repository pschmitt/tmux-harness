//! Agent discovery, transcript parsing and pane input for coding agents that
//! run as TUIs in tmux panes. No async runtime and no server: the daemon
//! (`tmux-harnessd`) builds on this.

pub mod activity;
pub mod agy_log;
pub mod agy_question;
pub mod agy_queue;
pub mod agy_server;
pub mod branch;
pub mod bypass_bash;
pub mod canary;
pub mod claude_facts;
pub mod claude_registry;
pub mod codex_appserver;
pub mod config;
pub mod default_model;
pub mod dialog;
pub mod effort;
pub mod facts;
pub mod gate;
pub mod images;
pub mod mode;
pub mod model;
pub mod model_lists;
pub mod move_banner;
pub mod opencode;
pub mod osc7501;
pub mod pace;
pub mod permission;
pub mod questions;
pub mod quick;
pub mod replies;
pub mod resets;
pub mod resume;
pub mod run;
pub mod scope;
pub mod send;
pub mod send_now;
pub mod state;
pub mod tmux;
pub mod transcript;
pub mod window_move;
