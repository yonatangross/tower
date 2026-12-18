//! tower-mcp: stdio MCP server. Scaffold; the read tools land next.

// One account row is one large `json!` literal.
#![recursion_limit = "256"]

pub mod protocol;
pub mod surface;
