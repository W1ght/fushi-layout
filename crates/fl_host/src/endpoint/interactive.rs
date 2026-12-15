//! 脚本仅由宿主以包模式显式启用。页面不能自行打开脚本或跳转到文件系统。
use super::{Endpoint, Reply};
use crate::{Error, Session, Version, View};
use fl_engine::dom::DomTree;
use fl_script::{HostAction, ScriptConfig, ScriptSession};
use serde_json::json;
use std::collections::BTreeMap;

pub(super) enum Scripts {
    Disabled,
    Ready,
    Running(Box<ScriptSession>),
}

impl Scripts {
    pub(super) fn reset(&mut self) {
        if !matches!(self, Self::Disabled) {
            *self = Self::Ready;
        }
    }
}

fn failed(_: String) -> Error {
    Error::Render("脚本会话失败".into())
}

fn snapshot(js: &mut ScriptSession) -> Result<String, Error> {
    let html = js.serialize_html().map_err(failed)?;
    if html.len() > 4 * 1024 * 1024 {
        return Err(Error::InvalidRequest);
    }
    Ok(html)
}

impl Endpoint {
    /// 同一个资源包上允许显式请求运行脚本。常规 load 仍关闭脚本。
    pub fn interactive(provider: std::sync::Arc<dyn crate::ResourceProvider>) -> Self {
        let mut host = Self::package(provider);
        host.scripts = Scripts::Ready;
        host
    }

    pub(super) fn load_interactive(&mut self, html: &str, view: View) -> Result<Reply, Error> {
        if self.session.closed {
            return Err(Error::Closed);
        }
        if matches!(self.scripts, Scripts::Disabled) {
            return Err(Error::InvalidRequest);
        }
        // 外链只可来自当前包。按原始 src 交给脚本运行时，缺失时不回退到磁盘。
        let mut sources = BTreeMap::new();
        let mut bytes_left = 4 * 1024 * 1024usize;
        let mut requests = 0;
        let dom = DomTree::parse_document(html).dom;
        for node in &dom.nodes {
            if dom.tag_name(node.id) != Some("script") {
                continue;
            }
            let Some(src) = dom.attr(node.id, "src") else {
                continue;
            };
            if sources.contains_key(src) {
                continue;
            }
            requests += 1;
            if requests > 32 {
                return Err(Error::InvalidRequest);
            }
            if let Some(bytes) =
                self.root
                    .source
                    .media(crate::ResourceKind::Script, &self.root.dir, src)
            {
                bytes_left = bytes_left
                    .checked_sub(bytes.len())
                    .ok_or(Error::InvalidRequest)?;
                sources.insert(
                    src.to_owned(),
                    String::from_utf8(bytes).map_err(|_| Error::InvalidRequest)?,
                );
            }
        }
        let config = ScriptConfig {
            script_sources: Some(sources),
            media_requests: true,
            device_pixel_ratio: view.dpr,
            ..ScriptConfig::default()
        };
        let mut js = ScriptSession::new(html, config).map_err(failed)?;
        let report = js.run_document_scripts().map_err(failed)?;
        if !report.errors.is_empty() {
            return Err(Error::Render("页面脚本加载失败".into()));
        }
        let parsed = DomTree::parse_document_scripting(&snapshot(&mut js)?, true);
        let reply = self
            .session
            .load_parsed(parsed, self.root.clone(), view, Self::frame)?;
        self.scripts = Scripts::Running(Box::new(js));
        Ok(reply)
    }

    pub(super) fn activate(&mut self, version: Version, x: f64, y: f64) -> Result<Reply, Error> {
        let path = self
            .session
            .hit(version, x, y)?
            .ok_or(Error::InvalidPoint)?
            .path
            .to_owned();
        // 只用宿主排版命中的元素下标。页面不能用 JSON 指定选择器或脚本。
        let selector = selector(&path)?;
        let Scripts::Running(js) = &mut self.scripts else {
            return Err(Error::InvalidRequest);
        };
        let doc = self.session.current(version)?;
        let hit = doc
            .snapshot
            .layout
            .hit_map
            .hit_test(x, y)
            .ok_or(Error::InvalidPoint)?;
        let dom = &doc.parsed.dom;
        // 脚本快照经 HTML5 重解析，树形可能变化。元素类型、标识和链接也必须与画面一致。
        let verified = js
            .with_dom(|live| {
                let id = live
                    .query_selector(live.document, &selector)
                    .ok()
                    .flatten()?;
                if live.tag_name(id) != dom.tag_name(hit)
                    || ["id", "href"]
                        .iter()
                        .any(|name| live.attr(id, name) != dom.attr(hit, name))
                {
                    return None;
                }
                fl_script::layout_bridge::element_path(live, id)
            })
            .map_err(failed)?;
        if verified.as_deref() != Some(path.as_str()) {
            return Err(Error::InvalidPoint);
        }
        // 点击之后若绘制失败，旧快照仍可用，已发生变更的脚本会话不可继续接收点击。
        let Scripts::Running(mut js) = std::mem::replace(&mut self.scripts, Scripts::Ready) else {
            unreachable!()
        };
        if !js.click(&selector).map_err(failed)?
            || !js.take_script_errors().map_err(failed)?.is_empty()
        {
            return Err(Error::Render("脚本点击未完成".into()));
        }
        let actions = js.take_host_actions().map_err(failed)?;
        let mut reply = publish(&mut self.session, version, &snapshot(&mut js)?)?;
        if let Some(action) = actions.first() {
            reply.metadata["action"] = match action {
                HostAction::PlaySound(key) => json!({"kind":"sound","target":key}),
                HostAction::OpenEntry(key) => json!({"kind":"entry","target":key}),
            };
        }
        self.scripts = Scripts::Running(js);
        Ok(reply)
    }
}

fn publish(session: &mut Session, version: Version, html: &str) -> Result<Reply, Error> {
    let doc = session.current(version)?;
    let next = Version {
        revision: version.revision.checked_add(1).ok_or(Error::Exhausted)?,
        ..version
    };
    let parsed = DomTree::parse_document_scripting(html, true);
    let snapshot = crate::render(
        &parsed,
        &doc.root,
        doc.snapshot.view.clone(),
        next,
        doc.snapshot.layout.script_geometry.viewport_scroll,
    )?;
    let reply = Endpoint::frame(&snapshot)?;
    let current = session.document.as_mut().ok_or(Error::Empty)?;
    current.parsed = parsed;
    current.snapshot = snapshot;
    session.inputs.clear();
    Ok(reply)
}

fn selector(path: &str) -> Result<String, Error> {
    let mut selector = String::from(":root");
    if !path.is_empty() {
        for part in path.split('/') {
            let index = part
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_add(1))
                .ok_or(Error::InvalidPoint)?;
            selector.push_str(&format!(" > :nth-child({index})"));
        }
    }
    Ok(selector)
}
