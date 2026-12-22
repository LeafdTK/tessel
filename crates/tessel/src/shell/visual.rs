//! visual mode: watching the agent work. with it on, the agent's own Bash
//! commands show in a terminal as they run (each headed by what it's for),
//! and in the browser you see it move, outline what it's about to use, and
//! type a letter at a time.
//!
//! it's an attribute of a chat, not a kind of chat: the chat's menu
//! turns it on and off.

use super::Shell;
use crate::bridge::Cmd;
use gpui_kit::*;

impl Shell {
    /// visual mode on or off for the open chat, and the panes to watch it in.
    pub(crate) fn set_visual(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.model.open_summary().map(|s| s.id) else { return };
        self.cmd(Cmd::SetVisual { session, visual: on });
        if on {
            self.show_visual_panes(window, cx);
        }
        cx.notify();
    }

    /// a terminal and the browser, beside the chat, unless they're there already.
    pub(crate) fn show_visual_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has = |this: &Shell, m: crate::ui::Module| this.ui.panes().iter().any(|p| p.module == Some(m) && this.pane_open(p));
        if !has(self, crate::ui::Module::Browser) {
            self.show_browser(window, cx);
        }
        if !has(self, crate::ui::Module::Terminal) {
            self.new_terminal(window, cx);
        }
    }
}
