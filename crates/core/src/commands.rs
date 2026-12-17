use std::collections::VecDeque;

use crate::document::{Annotation, AnnotationId, Document, RedactionRegion};
use crate::geometry::PhysicalRect;

pub const MAX_UNDO_STEPS: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub enum EditCommand {
    AddAnnotation(Annotation),
    InsertAnnotation {
        index: usize,
        annotation: Annotation,
    },
    ReplaceAnnotation {
        before: Annotation,
        after: Annotation,
    },
    RemoveAnnotation {
        index: usize,
        annotation: Annotation,
    },
    AddRedaction(RedactionRegion),
    InsertRedaction {
        index: usize,
        region: RedactionRegion,
    },
    RemoveRedaction {
        index: usize,
        region: RedactionRegion,
    },
    SetCrop(Option<PhysicalRect>),
}

impl EditCommand {
    pub fn involves_redaction(&self) -> bool {
        matches!(
            self,
            Self::AddRedaction(_) | Self::InsertRedaction { .. } | Self::RemoveRedaction { .. }
        )
    }
}

#[derive(Debug, Default)]
pub struct CommandStack {
    undo_stack: VecDeque<EditCommand>,
    redo_stack: Vec<EditCommand>,
    revision: u64,
    saved_revision: u64,
}

impl CommandStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn apply(&mut self, doc: &mut Document, cmd: EditCommand) {
        let inverse = execute_command(doc, &cmd);
        self.redo_stack.clear();
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(inverse);
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(cmd) = self.undo_stack.pop_back() else {
            return false;
        };
        let inverse = execute_command(doc, &cmd);
        self.redo_stack.push(inverse);
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(cmd) = self.redo_stack.pop() else {
            return false;
        };
        let inverse = execute_command(doc, &cmd);
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(inverse);
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Removes redaction-related entries from undo/redo history after redactions are permanently burned.
    pub fn clear_redaction_history_on_burn(&mut self) {
        self.undo_stack.retain(|cmd| !cmd.involves_redaction());
        self.redo_stack.retain(|cmd| !cmd.involves_redaction());
    }

    pub fn find_annotation(doc: &Document, id: AnnotationId) -> Option<(usize, &Annotation)> {
        doc.annotations
            .iter()
            .enumerate()
            .find(|(_, a)| a.id() == id)
    }
}

fn execute_command(doc: &mut Document, cmd: &EditCommand) -> EditCommand {
    match cmd {
        EditCommand::AddAnnotation(ann) => {
            let idx = doc.annotations.len();
            doc.annotations.push(ann.clone());
            EditCommand::RemoveAnnotation {
                index: idx,
                annotation: ann.clone(),
            }
        }
        EditCommand::InsertAnnotation { index, annotation } => {
            let pos = (*index).min(doc.annotations.len());
            doc.annotations.insert(pos, annotation.clone());
            EditCommand::RemoveAnnotation {
                index: pos,
                annotation: annotation.clone(),
            }
        }
        EditCommand::ReplaceAnnotation { before, after } => {
            if let Some(pos) = doc.annotations.iter().position(|a| a.id() == after.id()) {
                doc.annotations[pos] = after.clone();
            }
            EditCommand::ReplaceAnnotation {
                before: after.clone(),
                after: before.clone(),
            }
        }
        EditCommand::RemoveAnnotation { index, annotation } => {
            let pos = doc
                .annotations
                .iter()
                .position(|a| a.id() == annotation.id())
                .unwrap_or_else(|| (*index).min(doc.annotations.len().saturating_sub(1)));
            let removed = if pos < doc.annotations.len() {
                doc.annotations.remove(pos)
            } else {
                annotation.clone()
            };
            EditCommand::InsertAnnotation {
                index: pos,
                annotation: removed,
            }
        }
        EditCommand::AddRedaction(reg) => {
            let idx = doc.redactions.len();
            doc.redactions.push(reg.clone());
            EditCommand::RemoveRedaction {
                index: idx,
                region: reg.clone(),
            }
        }
        EditCommand::InsertRedaction { index, region } => {
            let pos = (*index).min(doc.redactions.len());
            doc.redactions.insert(pos, region.clone());
            EditCommand::RemoveRedaction {
                index: pos,
                region: region.clone(),
            }
        }
        EditCommand::RemoveRedaction { index, region } => {
            let pos = doc
                .redactions
                .iter()
                .position(|r| r.id == region.id)
                .unwrap_or_else(|| (*index).min(doc.redactions.len().saturating_sub(1)));
            let removed = if pos < doc.redactions.len() {
                doc.redactions.remove(pos)
            } else {
                region.clone()
            };
            EditCommand::InsertRedaction {
                index: pos,
                region: removed,
            }
        }
        EditCommand::SetCrop(next) => {
            let prev = doc.crop_rect;
            doc.crop_rect = *next;
            EditCommand::SetCrop(prev)
        }
    }
}
