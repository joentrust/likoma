use super::engine::{Engine, resolve};
use crate::bridge::{self, Mark, OpenDocuments, Reply, Request, SelectionInfo, TabInfo};
use crate::pdf::{
    search::Query,
    tools::{
        DEFAULT_MAX_CHARS, DEFAULT_MAX_RESULTS, DocumentInfo, Outline, SearchResults, TextRange,
    },
};
use rmcp::{
    ServerHandler,
    handler::server::{
        router::tool::ToolRouter,
        wrapper::{Json, Parameters},
    },
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::{JsonSchema, transform::RestrictFormats};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const INSTRUCTIONS: &str = "Tools for local PDF files. Pass an absolute path to a .pdf file; when this server is attached to a Likoma window, path may be omitted to use the document open there, get_open_documents lists every PDF the user shared with you, and get_open_document, get_selection, goto_page, and highlight act on that window. Pass several passages to one highlight call so the user approves them together. Page numbers are 1-based. Start with document_info and get_outline, then read text in ranges with get_text, passing next_page as from_page until it is null. Pages listed in pages_without_text have no text layer, so say they could not be read instead of skipping them.";

const PATH_DESCRIPTION: &str =
    "Absolute path to a .pdf file. When attached to Likoma, omit it to use the open document";

#[derive(Deserialize, JsonSchema)]
#[schemars(transform = RestrictFormats::default())]
pub(crate) struct GotoParams {
    #[schemars(description = PATH_DESCRIPTION)]
    path: Option<String>,
    #[schemars(description = "1-based page to show")]
    page: usize,
}

const MAX_HIGHLIGHTS: usize = 20;

#[derive(Deserialize, JsonSchema)]
#[schemars(transform = RestrictFormats::default())]
pub(crate) struct Passage {
    #[schemars(description = PATH_DESCRIPTION)]
    path: Option<String>,
    #[schemars(description = "1-based page that holds the text")]
    page: usize,
    #[schemars(
        description = "The exact passage to highlight, as it reads on the page. Matching ignores case, accents, and line breaks"
    )]
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(transform = RestrictFormats::default())]
pub(crate) struct HighlightParams {
    #[schemars(
        description = "Passages to highlight, at most 20, in one or more of the shared documents. The user approves them together"
    )]
    passages: Vec<Passage>,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct HighlightedPassage {
    path: String,
    page: usize,
    text: String,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Highlighted {
    passages: Vec<HighlightedPassage>,
    message: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(transform = RestrictFormats::default())]
pub(crate) struct EmptyParams {}

const ATTACHED_TOOLS: [&str; 5] = [
    "get_open_document",
    "get_open_documents",
    "get_selection",
    "goto_page",
    "highlight",
];

#[derive(Clone)]
pub(crate) struct Attach {
    pub endpoint: String,
    pub token: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(transform = RestrictFormats::default())]
pub(crate) struct PathParams {
    #[schemars(description = PATH_DESCRIPTION)]
    path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(transform = RestrictFormats::default())]
pub(crate) struct TextParams {
    #[schemars(description = PATH_DESCRIPTION)]
    path: Option<String>,
    #[schemars(description = "1-based page to start reading from (default 1)")]
    from_page: Option<usize>,
    #[schemars(description = "Maximum characters to return, at most 100000 (default 20000)")]
    max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(transform = RestrictFormats::default())]
pub(crate) struct SearchParams {
    #[schemars(description = PATH_DESCRIPTION)]
    path: Option<String>,
    #[schemars(description = "Text to find. Matches across line breaks")]
    query: String,
    #[schemars(description = "Match upper and lower case exactly (default false)")]
    match_case: Option<bool>,
    #[schemars(description = "Only match whole words (default false)")]
    whole_word: Option<bool>,
    #[schemars(description = "Maximum matches to return, at most 500 (default 50)")]
    max_results: Option<usize>,
}

#[derive(Clone)]
pub(crate) struct PdfServer {
    engine: Engine,
    attach: Option<Attach>,
    tool_router: ToolRouter<Self>,
}

impl PdfServer {
    async fn reader(&self, request: Request) -> Result<Reply, String> {
        let Some(attach) = self.attach.clone() else {
            return Err("this server is not attached to a Likoma window".into());
        };
        let reply = tokio::task::spawn_blocking(move || {
            bridge::call(&attach.endpoint, &attach.token, request)
        })
        .await
        .map_err(|error| format!("the request to Likoma failed: {error}"))?
        .map_err(|error| format!("{error:#}"))?;
        match reply {
            Reply::Error { message } => Err(message),
            reply => Ok(reply),
        }
    }

    async fn open_document(&self, path: Option<String>) -> Result<TabInfo, String> {
        match self.reader(Request::Tab { path }).await? {
            Reply::Tab(tab) => Ok(tab),
            _ => Err("Likoma sent an unexpected reply".into()),
        }
    }

    async fn target(&self, path: Option<String>) -> Result<PathBuf, String> {
        match path.filter(|path| !path.trim().is_empty()) {
            Some(path) => resolve(&path),
            None if self.attach.is_some() => resolve(&self.open_document(None).await?.path),
            None => Err("path is required".into()),
        }
    }
}

#[tool_router]
impl PdfServer {
    pub fn new(engine: Engine, attach: Option<Attach>) -> Self {
        let mut tool_router = Self::tool_router();
        if attach.is_none() {
            for name in ATTACHED_TOOLS {
                tool_router.remove_route(name);
            }
        }
        Self {
            engine,
            attach,
            tool_router,
        }
    }

    #[tool(
        description = "The document open in the attached Likoma window: path, title, current 1-based page, page count, and whether it is still locked by a password",
        annotations(read_only_hint = true)
    )]
    async fn get_open_document(
        &self,
        Parameters(_): Parameters<EmptyParams>,
    ) -> Result<Json<TabInfo>, String> {
        self.open_document(None).await.map(Json)
    }

    #[tool(
        description = "Every PDF the user shared with you from the attached Likoma window: path, title, current 1-based page, page count, whether it is locked, and which one is in front",
        annotations(read_only_hint = true)
    )]
    async fn get_open_documents(
        &self,
        Parameters(_): Parameters<EmptyParams>,
    ) -> Result<Json<OpenDocuments>, String> {
        match self.reader(Request::Tabs).await? {
            Reply::Tabs(documents) => Ok(Json(documents)),
            _ => Err("Likoma sent an unexpected reply".into()),
        }
    }

    #[tool(
        description = "The text the user has selected in the attached Likoma window, with its 1-based page. text is null when nothing is selected",
        annotations(read_only_hint = true)
    )]
    async fn get_selection(
        &self,
        Parameters(_): Parameters<EmptyParams>,
    ) -> Result<Json<SelectionInfo>, String> {
        match self.reader(Request::Selection).await? {
            Reply::Selection(selection) => Ok(Json(selection)),
            _ => Err("Likoma sent an unexpected reply".into()),
        }
    }

    #[tool(
        description = "Show a 1-based page in the attached Likoma window, switching to the tab that holds path when given",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn goto_page(
        &self,
        Parameters(params): Parameters<GotoParams>,
    ) -> Result<String, String> {
        let path = match params.path {
            Some(path) => Some(resolve(&path)?.to_string_lossy().into_owned()),
            None => None,
        };
        match self
            .reader(Request::GotoPage {
                path,
                page: params.page,
            })
            .await?
        {
            Reply::Done { message } => Ok(message),
            _ => Err("Likoma sent an unexpected reply".into()),
        }
    }

    #[tool(
        description = "Highlight passages in the documents shared from the attached Likoma window. Each highlight is added as an unsaved change the user can undo or save in its own document. Quote each passage exactly as it reads on the page, and send related passages in one call",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn highlight(
        &self,
        Parameters(params): Parameters<HighlightParams>,
    ) -> Result<Json<Highlighted>, String> {
        if params.passages.is_empty() {
            return Err("passages must not be empty".into());
        }
        if params.passages.len() > MAX_HIGHLIGHTS {
            return Err(format!(
                "At most {MAX_HIGHLIGHTS} passages can be highlighted at once."
            ));
        }
        let mut marks = Vec::with_capacity(params.passages.len());
        for (position, passage) in params.passages.into_iter().enumerate() {
            if passage.text.trim().is_empty() {
                return Err(format!("Passage {} has no text.", position + 1));
            }
            let path = self.target(passage.path).await?;
            let located = self
                .engine
                .locate(path.clone(), passage.page, passage.text)
                .await
                .map_err(|error| format!("Passage {}: {error}", position + 1))?;
            marks.push(Mark {
                path: path.to_string_lossy().into_owned(),
                page: passage.page,
                quote: located.quote,
                rects: located
                    .rects
                    .iter()
                    .map(|rect| [rect.left, rect.top, rect.right, rect.bottom])
                    .collect(),
            });
        }
        let passages = marks
            .iter()
            .map(|mark| HighlightedPassage {
                path: mark.path.clone(),
                page: mark.page,
                text: mark.quote.clone(),
            })
            .collect();
        match self.reader(Request::Highlight { marks }).await? {
            Reply::Done { message } => Ok(Json(Highlighted { passages, message })),
            _ => Err("Likoma sent an unexpected reply".into()),
        }
    }

    #[tool(
        description = "Page count, metadata, and which pages have no text layer (for example scanned pages)",
        annotations(read_only_hint = true)
    )]
    async fn document_info(
        &self,
        Parameters(params): Parameters<PathParams>,
    ) -> Result<Json<DocumentInfo>, String> {
        self.engine
            .info(self.target(params.path).await?)
            .await
            .map(Json)
    }

    #[tool(
        description = "The document's table of contents as a flat list with nesting levels and 1-based page numbers. Empty when the PDF has no outline",
        annotations(read_only_hint = true)
    )]
    async fn get_outline(
        &self,
        Parameters(params): Parameters<PathParams>,
    ) -> Result<Json<Outline>, String> {
        self.engine
            .outline(self.target(params.path).await?)
            .await
            .map(Json)
    }

    #[tool(
        description = "Text of consecutive pages, starting at from_page and stopping before max_chars is exceeded. Continue with next_page until it is null",
        annotations(read_only_hint = true)
    )]
    async fn get_text(
        &self,
        Parameters(params): Parameters<TextParams>,
    ) -> Result<Json<TextRange>, String> {
        self.engine
            .text(
                self.target(params.path).await?,
                params.from_page.unwrap_or(1),
                params.max_chars.unwrap_or(DEFAULT_MAX_CHARS),
            )
            .await
            .map(Json)
    }

    #[tool(
        description = "Find text in the whole document, ignoring case and accents by default. Returns each match with its 1-based page and surrounding text",
        annotations(read_only_hint = true)
    )]
    async fn search(
        &self,
        Parameters(params): Parameters<SearchParams>,
    ) -> Result<Json<SearchResults>, String> {
        if params.query.trim().is_empty() {
            return Err("query must not be empty".into());
        }
        let query = Query {
            text: params.query,
            match_case: params.match_case.unwrap_or(false),
            whole_word: params.whole_word.unwrap_or(false),
        };
        self.engine
            .search(
                self.target(params.path).await?,
                query,
                params.max_results.unwrap_or(DEFAULT_MAX_RESULTS),
            )
            .await
            .map(Json)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for PdfServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("likoma", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}
