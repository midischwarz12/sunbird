//! Plugin menu sheets, like the message long-press one, and their answers.

use std::{
   sync::{
      atomic::{
         AtomicU32,
         Ordering,
      },
      mpsc::{
         Sender,
         channel,
      },
   },
   thread,
};

use phoenix_runtime::UiRefusal;
use phoenix_ui_mobile::Op;

use crate::patches::{
   ACTIVE,
   Before,
   Handler,
   Patches,
   Place,
   Slot,
   SlotKind,
   root_id,
   targets,
   worker::{
      Job,
      WORKER_THREAD,
      queue,
   },
};

/// A menu sheet row a plugin asked for.
pub struct MenuItem {
   pub label:  String,
   pub icon:   Option<String>,
   pub danger: bool,
}

/// Who takes a menu sheet's chosen row.
pub enum Answer {
   /// A thread waiting in [`show`].
   Wait(Sender<i32>),
   /// Wasm action `action`, pressed on `message`, whose child row is chosen.
   Submenu { action: u64, message: String },
}

impl Answer {
   /// Hands over the chosen row, or -1 when the sheet was swiped away.
   pub fn send(self, index: i32) {
      match self {
         Self::Wait(sender) => {
            let _ = sender.send(index);
         },
         Self::Submenu { action, message } => {
            if let Ok(child) = u32::try_from(index) {
               queue(Job::ActionChild {
                  action,
                  child,
                  message,
               });
            }
         },
      }
   }
}

/// Scrollable text content shown inside a plugin sheet.
pub struct SheetBody {
   pub text:      String,
   pub monospace: bool,
   pub highlight: bool,
}

pub(super) fn next_id() -> u32 {
   static NEXT: AtomicU32 = AtomicU32::new(1);
   NEXT.fetch_add(1, Ordering::Relaxed)
}

pub fn open_text_sheet(title: &str, message: &str) -> Result<u32, UiRefusal> {
   if root_id().is_none() {
      return Err(UiRefusal::Failed);
   }
   let id = next_id();
   ACTIVE.store(true, Ordering::Release);
   queue(Job::Menu {
      id,
      title: Some(title.to_owned()),
      body: Some(SheetBody {
         text:      message.to_owned(),
         monospace: false,
         highlight: false,
      }),
      items: Vec::new(),
      answer: None,
   });
   Ok(id)
}

pub fn close_text_sheet(id: u32) {
   queue(Job::CloseMenu {
      menu:  id,
      index: -1,
   });
}

/// Shows a menu sheet like the message long-press one, with `body` over the
/// rows when given, and waits for the choice: the row's index, -1 when it was
/// swiped away, or `None` before Phoenix's view tree is up. Also `None` on
/// the worker, which can't draw the sheet while it waits here.
pub fn show(title: Option<String>, body: Option<SheetBody>, items: Vec<MenuItem>) -> Option<i32> {
   if thread::current().name() == Some(WORKER_THREAD) {
      log::warn!("patches: a menu was asked for from a plugin callback, it can't open there");
      return None;
   }
   let (answer, receiver) = channel();
   queue(Job::Menu {
      id: next_id(),
      title,
      body,
      items,
      answer: Some(Answer::Wait(answer)),
   });
   receiver.recv().ok()
}

impl Patches {
   /// Shows a menu sheet over everything, like the message long-press one.
   /// Phoenix stacks a sheet under the root above every other sheet.
   pub fn open_menu(
      &mut self,
      menu: u32,
      title: Option<&str>,
      body: Option<&SheetBody>,
      items: Vec<MenuItem>,
      answer: Option<Answer>,
   ) -> Vec<Op> {
      let Some(host) = self.mirror.root() else {
         return Vec::new();
      };
      let rows = items
         .into_iter()
         .enumerate()
         .map(|(index, item)| {
            targets::MenuRow {
               label:  item.label,
               icon:   item.icon,
               danger: item.danger,
               press:  Handler::Choice {
                  menu,
                  index: i32::try_from(index).unwrap_or_default(),
               },
               id:     None,
            }
         })
         .collect();
      let draft = self
         .templates
         .menu(title, body, rows, &Handler::Choice { menu, index: -1 });
      let mut out = Vec::new();
      let mut all = Vec::new();
      let root = self.emit(draft, None, &mut out, &mut all);
      self.slots.push(Slot {
         kind: SlotKind::Menu(menu),
         anchor: host,
         parent: host,
         before: Before::End,
         place: Place::Screen,
         roots: vec![root],
         all,
      });
      if let Some(answer) = answer {
         self.menus.insert(menu, answer);
      }
      out.push(Op::Children {
         id:  host,
         ids: self.merged(host),
      });
      out
   }

   pub fn close_menu(&mut self, menu: u32, index: i32) -> Vec<Op> {
      if let Some(answer) = self.menus.remove(&menu) {
         answer.send(index);
      }
      let Some(at) = self
         .slots
         .iter()
         .position(|slot| slot.kind == SlotKind::Menu(menu))
      else {
         return Vec::new();
      };
      let slot = self.slots.remove(at);
      self.forget_ids(&slot.all);
      let mut out = Vec::new();
      if self.mirror.has_kids(slot.parent) {
         out.push(Op::Children {
            id:  slot.parent,
            ids: self.merged(slot.parent),
         });
      }
      out.push(Op::Delete { ids: slot.all });
      out
   }
}

#[cfg(test)]
mod tests {
   use std::sync::mpsc::{
      TryRecvError,
      channel,
   };

   use phoenix_ui_mobile::{
      Op,
      ViewKind,
   };

   use super::{
      Answer,
      MenuItem,
      Patches,
      next_id,
   };
   use crate::patches::FIRST_ID;

   fn rooted() -> Patches {
      let mut state = Patches {
         next_id: FIRST_ID,
         ..Patches::default()
      };
      state.mirror.apply(
         &[Op::Root { id: 1 }, Op::Children {
            id:  1,
            ids: Vec::new(),
         }],
         false,
      );
      state
   }

   #[test]
   fn closing_a_dismissed_sheet_leaves_its_replacement_open() {
      let mut state = rooted();
      let first = next_id();
      assert_ne!(
         state.open_menu(first, None, None, Vec::new(), None),
         Vec::new()
      );
      assert_ne!(state.close_menu(first, -1), Vec::new());

      let replacement = next_id();
      let body = super::SheetBody {
         text:      "history".to_owned(),
         monospace: false,
         highlight: false,
      };
      let ops = state.open_menu(replacement, Some("History"), Some(&body), Vec::new(), None);
      for expected in [ViewKind::Sheet, ViewKind::Scroll, ViewKind::Text] {
         assert!(
            ops.iter()
               .any(|op| { matches!(op, Op::Create { kind, .. } if *kind == expected) })
         );
      }
      let roots = state.merged(1);
      assert_eq!(state.close_menu(first, -1), Vec::new());
      assert_eq!(state.merged(1), roots);
      assert_ne!(state.close_menu(replacement, -1), Vec::new());
      assert!(state.slots.is_empty());
      assert!(state.handlers.is_empty());
      assert_eq!(state.close_menu(replacement, -1), Vec::new());
   }

   #[test]
   fn closing_a_text_sheet_does_not_answer_a_chooser() {
      let mut state = rooted();
      let (answer, receiver) = channel();
      let chooser = next_id();
      let options = vec![MenuItem {
         label:  "Open".to_owned(),
         icon:   None,
         danger: false,
      }];
      state.open_menu(chooser, None, None, options, Some(Answer::Wait(answer)));
      let sheet = next_id();
      state.open_menu(sheet, None, None, Vec::new(), None);
      state.close_menu(sheet, -1);
      assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
      state.close_menu(chooser, 0);
      assert_eq!(receiver.try_recv(), Ok(0));
      assert_eq!(state.close_menu(chooser, -1), Vec::new());
      assert_eq!(receiver.try_recv(), Err(TryRecvError::Disconnected));
   }

   #[test]
   fn a_missing_root_drops_the_answer_without_mounting() {
      let mut state = Patches::default();
      let (answer, receiver) = channel();
      let id = next_id();
      assert_eq!(
         state.open_menu(id, None, None, Vec::new(), Some(Answer::Wait(answer))),
         Vec::new()
      );
      assert_eq!(receiver.try_recv(), Err(TryRecvError::Disconnected));
      assert_eq!(
         state.open_menu(next_id(), None, None, Vec::new(), None),
         Vec::new()
      );
      assert!(state.slots.is_empty());
      assert!(state.menus.is_empty());
   }
}
