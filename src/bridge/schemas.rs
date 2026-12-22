//! Static MCP `tools/list` catalog and JSON Schemas for all 7 Ruvi bridge tools.

use serde_json::{Value, json};

/// Tool name constants matching Ruvi decision 0007.
pub const TOOL_OPEN_FILE: &str = "open_file";
pub const TOOL_GET_OPEN_BUFFERS: &str = "get_open_buffers";
pub const TOOL_READ_BUFFER: &str = "read_buffer";
pub const TOOL_GET_SELECTION: &str = "get_selection";
pub const TOOL_GET_DIAGNOSTICS: &str = "get_diagnostics";
pub const TOOL_PROPOSE_EDIT: &str = "propose_edit";
pub const TOOL_SHOW_MESSAGE: &str = "show_message";

/// Returns the MCP `tools/list` result payload for all 7 tools.
#[must_use]
pub fn tools_list() -> Value {
    json!({
        "tools": [
            open_file_tool(),
            get_open_buffers_tool(),
            read_buffer_tool(),
            get_selection_tool(),
            get_diagnostics_tool(),
            propose_edit_tool(),
            show_message_tool(),
        ]
    })
}

fn open_file_tool() -> Value {
    json!({
        "name": TOOL_OPEN_FILE,
        "description": "Open a file in Ruvi and show it to the user, optionally at a line.",
        "inputSchema": {
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "File to open: relative to the project root, or absolute inside it."
                },
                "line": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "0-based line to put the cursor on."
                },
                "col": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "0-based column, in characters."
                }
            }
        }
    })
}

fn get_open_buffers_tool() -> Value {
    json!({
        "name": TOOL_GET_OPEN_BUFFERS,
        "description": "List the buffers open in Ruvi (path, filetype, version, unsaved \
                        changes), the active buffer, the cursor and the mode.",
        "inputSchema": {
            "type": "object",
            "properties": {}
        }
    })
}

fn read_buffer_tool() -> Value {
    json!({
        "name": TOOL_READ_BUFFER,
        "description": "Read the text of an open buffer as the user sees it, unsaved \
                        changes included, and its version. Use lines to read only part of it.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "File of an open buffer: relative to the project root, or absolute. Leave out to read the active buffer."
                },
                "start_line": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "First line to read, 0-based. Leave out both lines for the whole buffer."
                },
                "end_line": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Last line to read, inclusive. Defaults to the end of the buffer."
                }
            }
        }
    })
}

fn get_selection_tool() -> Value {
    json!({
        "name": TOOL_GET_SELECTION,
        "description": "The user's current selection in Ruvi: file, mode, range and text. \
                        selection is null when nothing is selected.",
        "inputSchema": {
            "type": "object",
            "properties": {}
        }
    })
}

fn get_diagnostics_tool() -> Value {
    json!({
        "name": TOOL_GET_DIAGNOSTICS,
        "description": "Diagnostics (errors, warnings) from Ruvi's language servers, for one \
                        open buffer or for all of them.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "File of an open buffer. Leave out for every open buffer."
                }
            }
        }
    })
}

fn position_schema() -> Value {
    json!({
        "type": "object",
        "required": ["line", "col"],
        "properties": {
            "line": {
                "type": "integer",
                "minimum": 0,
                "description": "0-based line."
            },
            "col": {
                "type": "integer",
                "minimum": 0,
                "description": "0-based column, in Unicode characters."
            }
        }
    })
}

fn propose_edit_tool() -> Value {
    let pos = position_schema();
    json!({
        "name": TOOL_PROPOSE_EDIT,
        "description": "Propose edits to one file. Ruvi shows them as a diff the user \
                        accepts or rejects hunk by hunk; nothing changes until they decide. \
                        Answers with the decision: accepted, partial or rejected, and what was applied.",
        "inputSchema": {
            "type": "object",
            "required": ["path", "edits"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "File to change: relative to the project root, or absolute inside it."
                },
                "edits": {
                    "type": "array",
                    "description": "Replacements, all referring to the current text of the file. They must not overlap. Lines and columns are 0-based; columns count characters.",
                    "items": {
                        "type": "object",
                        "required": ["start", "end", "text"],
                        "properties": {
                            "start": pos,
                            "end": pos,
                            "text": {
                                "type": "string",
                                "description": "New text for the range; empty to delete."
                            }
                        }
                    }
                },
                "version": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Buffer version the edits refer to (from read_buffer). Leave out for a file that is not open; with it, Ruvi refuses edits to text that changed since."
                },
                "title": {
                    "type": "string",
                    "description": "Short title for the review, such as \"Fix the off-by-one in parse\"."
                },
                "description": {
                    "type": "string",
                    "description": "Why the change is proposed, shown with the review."
                }
            }
        }
    })
}

fn show_message_tool() -> Value {
    json!({
        "name": TOOL_SHOW_MESSAGE,
        "description": "Show a short message to the user on Ruvi's command line.",
        "inputSchema": {
            "type": "object",
            "required": ["message"],
            "properties": {
                "message": {
                    "type": "string",
                    "description": "Text shown on Ruvi's command line."
                },
                "level": {
                    "type": "string",
                    "enum": ["info", "warn", "error"],
                    "description": "info (default), warn or error."
                }
            }
        }
    })
}
