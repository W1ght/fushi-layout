// 词典用 DOM 子集与 W3C 事件/样式/虚拟时钟垫片（由 fl_script 在沙箱 Boa 上下文中初始化）。
// 零网络能力（不暴露 fetch / XMLHttpRequest / WebSocket / EventSource）。
(function (global) {
  'use strict';

  const native = global.__fl_dom;
  const nodeCache = new Map();
  const listenerMap = new Map();
  const timerCallbacks = new Map();
  let readyStateValue = 'loading';

  function camelToKebab(prop) {
    if (prop === 'cssFloat' || prop === 'styleFloat') return 'float';
    if (prop.startsWith('--')) return prop;
    return prop.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());
  }

  function kebabToCamel(prop) {
    if (prop === 'float') return 'cssFloat';
    if (prop.startsWith('--')) return prop;
    return prop.replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
  }

  function parseInlineStyleMap(raw) {
    const map = new Map();
    if (!raw) return map;
    for (const part of String(raw).split(';')) {
      const idx = part.indexOf(':');
      if (idx <= 0) continue;
      const key = part.slice(0, idx).trim().toLowerCase();
      let val = part.slice(idx + 1).trim();
      if (val.toLowerCase().endsWith('!important')) {
        val = val.slice(0, -10).trim();
      }
      if (key && val) map.set(key, val);
    }
    return map;
  }

  function serializeInlineStyleMap(map) {
    const parts = [];
    for (const [k, v] of map.entries()) {
      parts.push(k + ': ' + v);
    }
    return parts.join('; ');
  }

  function createStyleProxy(nodeId) {
    const target = {
      get cssText() {
        return native.getAttr(nodeId, 'style') || '';
      },
      set cssText(val) {
        const s = val == null ? '' : String(val).trim();
        if (s) {
          native.setAttr(nodeId, 'style', s);
        } else {
          native.removeAttr(nodeId, 'style');
        }
      },
      getPropertyValue(name) {
        const map = parseInlineStyleMap(native.getAttr(nodeId, 'style') || '');
        return map.get(String(name).trim().toLowerCase()) || '';
      },
      setProperty(name, value) {
        const key = String(name).trim().toLowerCase();
        const map = parseInlineStyleMap(native.getAttr(nodeId, 'style') || '');
        const s = value == null ? '' : String(value).trim();
        if (!s) {
          map.delete(key);
        } else {
          map.set(key, s);
        }
        const serialized = serializeInlineStyleMap(map);
        if (serialized) {
          native.setAttr(nodeId, 'style', serialized);
        } else {
          native.removeAttr(nodeId, 'style');
        }
      },
      removeProperty(name) {
        const key = String(name).trim().toLowerCase();
        const map = parseInlineStyleMap(native.getAttr(nodeId, 'style') || '');
        const prev = map.get(key) || '';
        map.delete(key);
        const serialized = serializeInlineStyleMap(map);
        if (serialized) {
          native.setAttr(nodeId, 'style', serialized);
        } else {
          native.removeAttr(nodeId, 'style');
        }
        return prev;
      },
    };

    return new Proxy(target, {
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return Reflect.get(obj, prop, receiver);
        }
        return obj.getPropertyValue(camelToKebab(String(prop)));
      },
      set(obj, prop, value, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return Reflect.set(obj, prop, value, receiver);
        }
        obj.setProperty(camelToKebab(String(prop)), value);
        return true;
      },
      has(obj, prop) {
        if (typeof prop === 'symbol' || prop in obj) return true;
        return typeof prop === 'string';
      },
    });
  }

  function createComputedStyleProxy(styleObj) {
    const target = {
      getPropertyValue(name) {
        const key = String(name).trim().toLowerCase();
        return Object.hasOwn(styleObj, key) ? styleObj[key] : '';
      },
    };
    return new Proxy(target, {
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return Reflect.get(obj, prop, receiver);
        }
        return obj.getPropertyValue(camelToKebab(String(prop)));
      },
    });
  }

  function createDatasetProxy(nodeId) {
    return new Proxy(
      {},
      {
        get(_, prop) {
          if (typeof prop === 'symbol') return undefined;
          const attr = 'data-' + camelToKebab(String(prop));
          const val = native.getAttr(nodeId, attr);
          return val === null ? undefined : val;
        },
        set(_, prop, value) {
          if (typeof prop === 'symbol') return false;
          const attr = 'data-' + camelToKebab(String(prop));
          native.setAttr(nodeId, attr, String(value));
          return true;
        },
        deleteProperty(_, prop) {
          if (typeof prop === 'symbol') return false;
          const attr = 'data-' + camelToKebab(String(prop));
          native.removeAttr(nodeId, attr);
          return true;
        },
        ownKeys() {
          const pairs = JSON.parse(native.getAttrsJson(nodeId));
          const keys = [];
          for (const [k] of pairs) {
            if (k.startsWith('data-')) keys.push(kebabToCamel(k.slice(5)));
          }
          return keys;
        },
        getOwnPropertyDescriptor(_, prop) {
          const attr = 'data-' + camelToKebab(String(prop));
          const val = native.getAttr(nodeId, attr);
          if (val === null) return undefined;
          return { enumerable: true, configurable: true, value: val };
        },
      }
    );
  }

  class DOMTokenList {
    constructor(nodeId) {
      this._id = nodeId;
    }
    _tokens() {
      const raw = native.getAttr(this._id, 'class') || '';
      return raw.trim() ? raw.trim().split(/\s+/) : [];
    }
    _save(tokens) {
      native.setAttr(this._id, 'class', tokens.join(' '));
    }
    get length() {
      return this._tokens().length;
    }
    item(index) {
      const list = this._tokens();
      return index >= 0 && index < list.length ? list[index] : null;
    }
    contains(token) {
      return this._tokens().includes(String(token));
    }
    add(...tokens) {
      const list = this._tokens();
      for (const t of tokens) {
        const s = String(t).trim();
        if (s && !list.includes(s)) list.push(s);
      }
      this._save(list);
    }
    remove(...tokens) {
      const rm = new Set(tokens.map((t) => String(t).trim()));
      this._save(this._tokens().filter((t) => !rm.has(t)));
    }
    toggle(token, force) {
      const s = String(token).trim();
      const has = this.contains(s);
      if (force === true) {
        this.add(s);
        return true;
      }
      if (force === false) {
        this.remove(s);
        return false;
      }
      if (has) {
        this.remove(s);
        return false;
      }
      this.add(s);
      return true;
    }
    replace(oldTok, newTok) {
      const list = this._tokens();
      const idx = list.indexOf(String(oldTok));
      if (idx < 0) return false;
      list[idx] = String(newTok);
      this._save(list);
      return true;
    }
    toString() {
      return native.getAttr(this._id, 'class') || '';
    }
  }

  class Event {
    constructor(type, init) {
      const opts = init || {};
      this.type = String(type);
      this.bubbles = Boolean(opts.bubbles);
      this.cancelable = Boolean(opts.cancelable);
      this.composed = Boolean(opts.composed);
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this.eventPhase = 0;
      this.timeStamp = Date.now();
      this._stopped = false;
      this._immediateStopped = false;
    }
    preventDefault() {
      if (this.cancelable) this.defaultPrevented = true;
    }
    stopPropagation() {
      this._stopped = true;
    }
    stopImmediatePropagation() {
      this._stopped = true;
      this._immediateStopped = true;
    }
  }

  class CustomEvent extends Event {
    constructor(type, init) {
      super(type, init);
      this.detail = init && 'detail' in init ? init.detail : null;
    }
  }

  function normalizeCapture(options) {
    if (typeof options === 'boolean') return options;
    if (options && typeof options === 'object') return Boolean(options.capture);
    return false;
  }

  function invokeTargetListeners(target, event, capturePhase) {
    const map = listenerMap.get(target);
    if (!map) return;
    const entries = map.get(event.type);
    if (!entries || entries.length === 0) return;

    event.currentTarget = target;
    for (const entry of entries.slice()) {
      if (event._immediateStopped) break;
      if (entry.capture !== capturePhase) continue;
      if (entry.once) {
        target.removeEventListener(event.type, entry.fn, entry.capture);
      }
      if (typeof entry.fn === 'function') {
        entry.fn.call(target, event);
      } else if (entry.fn && typeof entry.fn.handleEvent === 'function') {
        entry.fn.handleEvent(event);
      }
    }
  }

  function buildEventPath(target) {
    const path = [];
    let cur = target;
    while (cur) {
      path.push(cur);
      if (cur === global.document) {
        path.push(global);
        break;
      }
      cur = cur.parentNode || null;
    }
    return path;
  }

  function maybeDispatchAnchorProtocol(target, event) {
    if (event.type !== 'click' || event.defaultPrevented) return;
    let cur = target;
    while (cur && cur.nodeType === 1) {
      if (cur.tagName === 'A') {
        const href = cur.getAttribute('href') || '';
        if (href.startsWith('entry://') || href.startsWith('sound://')) {
          native.emitHostAction(href);
        }
        return;
      }
      cur = cur.parentNode;
    }
  }

  class EventTarget {
    addEventListener(type, fn, options) {
      if (!fn) return;
      const capture = normalizeCapture(options);
      const once = Boolean(options && typeof options === 'object' && options.once);
      let map = listenerMap.get(this);
      if (!map) {
        map = new Map();
        listenerMap.set(this, map);
      }
      let list = map.get(type);
      if (!list) {
        list = [];
        map.set(type, list);
      }
      const exists = list.some((e) => e.fn === fn && e.capture === capture);
      if (!exists) list.push({ fn, capture, once });
    }

    removeEventListener(type, fn, options) {
      const map = listenerMap.get(this);
      if (!map) return;
      const list = map.get(type);
      if (!list) return;
      const capture = normalizeCapture(options);
      map.set(
        type,
        list.filter((e) => e.fn !== fn || e.capture !== capture)
      );
    }

    dispatchEvent(event) {
      event.target = this;
      const path = buildEventPath(this);
      // 1. 捕获阶段（从 window/document 向下至目标父节点）
      event.eventPhase = 1;
      for (let i = path.length - 1; i > 0; i--) {
        if (event._stopped) break;
        invokeTargetListeners(path[i], event, true);
      }
      // 2. 目标阶段
      if (!event._stopped) {
        event.eventPhase = 2;
        invokeTargetListeners(this, event, true);
        if (!event._immediateStopped) {
          invokeTargetListeners(this, event, false);
        }
      }
      // 3. 冒泡阶段
      if (event.bubbles && !event._stopped) {
        event.eventPhase = 3;
        for (let i = 1; i < path.length; i++) {
          if (event._stopped) break;
          invokeTargetListeners(path[i], event, false);
        }
      }
      event.currentTarget = null;
      event.eventPhase = 0;
      maybeDispatchAnchorProtocol(this, event);
      return !event.defaultPrevented;
    }
  }

  function wrapIdList(ids) {
    return ids.map((id) => wrapNode(id));
  }

  function wrapNullable(id) {
    return id < 0 ? null : wrapNode(id);
  }

  class Node extends EventTarget {
    constructor(id, nodeType, nodeName) {
      super();
      this._id = id;
      this.nodeType = nodeType;
      this.nodeName = nodeName;
      this.namespaceURI = null;
    }
    get ownerDocument() {
      return this.nodeType === 9 ? null : global.document;
    }
    get parentNode() {
      return wrapNullable(native.getParent(this._id));
    }
    get parentElement() {
      const p = this.parentNode;
      return p && p.nodeType === 1 ? p : null;
    }
    get childNodes() {
      return wrapIdList(JSON.parse(native.getChildNodesJson(this._id)));
    }
    get firstChild() {
      const list = this.childNodes;
      return list.length > 0 ? list[0] : null;
    }
    get lastChild() {
      const list = this.childNodes;
      return list.length > 0 ? list[list.length - 1] : null;
    }
    get previousSibling() {
      return wrapNullable(native.getSibling(this._id, -1, false));
    }
    get nextSibling() {
      return wrapNullable(native.getSibling(this._id, 1, false));
    }
    get textContent() {
      return native.getText(this._id);
    }
    set textContent(val) {
      native.setText(this._id, val == null ? '' : String(val));
    }
    get nodeValue() {
      if (this.nodeType === 3 || this.nodeType === 8) return native.getText(this._id);
      return null;
    }
    set nodeValue(val) {
      if (this.nodeType === 3 || this.nodeType === 8) {
        native.setText(this._id, val == null ? '' : String(val));
      }
    }
    get isConnected() {
      return native.isConnected(this._id);
    }
    appendChild(child) {
      native.appendChild(this._id, child._id);
      return child;
    }
    insertBefore(newChild, refChild) {
      native.insertBefore(this._id, newChild._id, refChild ? refChild._id : -1);
      return newChild;
    }
    removeChild(child) {
      native.removeChild(this._id, child._id);
      return child;
    }
    replaceChild(newChild, oldChild) {
      native.replaceChild(this._id, newChild._id, oldChild._id);
      return oldChild;
    }
    cloneNode(deep) {
      return wrapNode(native.cloneNode(this._id, Boolean(deep)));
    }
    contains(other) {
      if (!other || typeof other._id !== 'number') return false;
      return native.contains(this._id, other._id);
    }
    compareDocumentPosition(other) {
      if (!other || typeof other._id !== 'number') return 1;
      return native.comparePos(this._id, other._id);
    }
    hasChildNodes() {
      return this.childNodes.length > 0;
    }
    remove() {
      if (this.parentNode) this.parentNode.removeChild(this);
    }
  }

  Node.ELEMENT_NODE = 1;
  Node.TEXT_NODE = 3;
  Node.COMMENT_NODE = 8;
  Node.DOCUMENT_NODE = 9;
  Node.DOCUMENT_FRAGMENT_NODE = 11;

  class Text extends Node {
    constructor(id) {
      super(id, 3, '#text');
    }
    get data() {
      return native.getText(this._id);
    }
    set data(val) {
      native.setText(this._id, val == null ? '' : String(val));
    }
    get length() {
      return this.data.length;
    }
  }

  class Comment extends Node {
    constructor(id) {
      super(id, 8, '#comment');
    }
    get data() {
      return native.getText(this._id);
    }
    set data(val) {
      native.setText(this._id, val == null ? '' : String(val));
    }
  }

  class DocumentFragment extends Node {
    constructor(id) {
      super(id, 11, '#document-fragment');
    }
    get children() {
      return wrapIdList(JSON.parse(native.getChildrenJson(this._id)));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(this._id, String(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(JSON.parse(native.queryAllJson(this._id, String(sel))));
    }
  }

  class Element extends Node {
    constructor(id, tagLower) {
      super(id, 1, tagLower.toUpperCase());
      this.tagName = tagLower.toUpperCase();
      this._style = createStyleProxy(id);
      this._classList = new DOMTokenList(id);
      this._dataset = createDatasetProxy(id);
    }
    get style() {
      return this._style;
    }
    get classList() {
      return this._classList;
    }
    get dataset() {
      return this._dataset;
    }
    get id() {
      return native.getAttr(this._id, 'id') || '';
    }
    set id(val) {
      native.setAttr(this._id, 'id', String(val));
    }
    get className() {
      return native.getAttr(this._id, 'class') || '';
    }
    set className(val) {
      native.setAttr(this._id, 'class', String(val));
    }
    get href() {
      return native.getAttr(this._id, 'href') || '';
    }
    set href(val) {
      native.setAttr(this._id, 'href', String(val));
    }
    get src() {
      return native.getAttr(this._id, 'src') || '';
    }
    set src(val) {
      native.setAttr(this._id, 'src', String(val));
    }
    get type() {
      return native.getAttr(this._id, 'type') || '';
    }
    set type(val) {
      native.setAttr(this._id, 'type', String(val));
    }
    get value() {
      const v = native.getAttr(this._id, 'value');
      return v === null ? '' : v;
    }
    set value(val) {
      native.setAttr(this._id, 'value', String(val));
    }
    get checked() {
      return native.hasAttr(this._id, 'checked');
    }
    set checked(val) {
      if (val) native.setAttr(this._id, 'checked', '');
      else native.removeAttr(this._id, 'checked');
    }
    get disabled() {
      return native.hasAttr(this._id, 'disabled');
    }
    set disabled(val) {
      if (val) native.setAttr(this._id, 'disabled', '');
      else native.removeAttr(this._id, 'disabled');
    }
    get innerHTML() {
      return native.getInnerHtml(this._id);
    }
    set innerHTML(val) {
      native.setInnerHtml(this._id, val == null ? '' : String(val));
    }
    get outerHTML() {
      return native.getOuterHtml(this._id);
    }
    get text() {
      return this.textContent;
    }
    set text(val) {
      this.textContent = val;
    }
    get children() {
      return wrapIdList(JSON.parse(native.getChildrenJson(this._id)));
    }
    get firstElementChild() {
      const c = this.children;
      return c.length > 0 ? c[0] : null;
    }
    get lastElementChild() {
      const c = this.children;
      return c.length > 0 ? c[c.length - 1] : null;
    }
    get previousElementSibling() {
      return wrapNullable(native.getSibling(this._id, -1, true));
    }
    get nextElementSibling() {
      return wrapNullable(native.getSibling(this._id, 1, true));
    }
    get attributes() {
      const pairs = JSON.parse(native.getAttrsJson(this._id));
      return pairs.map(([name, value]) => ({ name, value, specified: true }));
    }
    getAttribute(name) {
      return native.getAttr(this._id, String(name));
    }
    setAttribute(name, value) {
      native.setAttr(this._id, String(name), String(value));
    }
    removeAttribute(name) {
      native.removeAttr(this._id, String(name));
    }
    hasAttribute(name) {
      return native.hasAttr(this._id, String(name));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(this._id, String(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(JSON.parse(native.queryAllJson(this._id, String(sel))));
    }
    getElementsByTagName(tag) {
      return wrapIdList(JSON.parse(native.getByTagJson(this._id, String(tag))));
    }
    getElementsByClassName(cls) {
      return wrapIdList(JSON.parse(native.getByClassJson(this._id, String(cls))));
    }
    matches(sel) {
      return native.matches(this._id, String(sel));
    }
    webkitMatchesSelector(sel) {
      return this.matches(sel);
    }
    closest(sel) {
      let cur = this;
      while (cur && cur.nodeType === 1) {
        if (cur.matches(sel)) return cur;
        cur = cur.parentElement;
      }
      return null;
    }
    click() {
      const ev = new Event('click', { bubbles: true, cancelable: true });
      this.dispatchEvent(ev);
    }
    getBoundingClientRect() {
      return JSON.parse(native.getRectJson(this._id));
    }
    getClientRects() {
      const r = this.getBoundingClientRect();
      return r.width > 0 || r.height > 0 ? [r] : [];
    }
    get offsetWidth() {
      return this.getBoundingClientRect().width;
    }
    get offsetHeight() {
      return this.getBoundingClientRect().height;
    }
    get clientWidth() {
      return this.offsetWidth;
    }
    get clientHeight() {
      return this.offsetHeight;
    }
    get scrollWidth() {
      return this.offsetWidth;
    }
    get scrollHeight() {
      return this.offsetHeight;
    }
    get offsetParent() {
      return this.parentElement;
    }
  }

  class HTMLElement extends Element {}

  class Document extends Node {
    constructor(id) {
      super(id, 9, '#document');
      this.compatMode = 'CSS1Compat';
      this.defaultView = global;
      this.location = global.location;
      this.implementation = {
        createHTMLDocument() {
          return wrapNode(native.createSubDocument());
        },
      };
    }
    get readyState() {
      return readyStateValue;
    }
    get documentElement() {
      return wrapNullable(native.getSpecialNode(this._id, 'html'));
    }
    get head() {
      return wrapNullable(native.getSpecialNode(this._id, 'head'));
    }
    get body() {
      return wrapNullable(native.getSpecialNode(this._id, 'body'));
    }
    createElement(tag) {
      return wrapNode(native.createElem(String(tag)));
    }
    createElementNS(_, tag) {
      return this.createElement(tag);
    }
    createTextNode(text) {
      return wrapNode(native.createText(String(text)));
    }
    createComment(text) {
      return wrapNode(native.createComment(String(text)));
    }
    createDocumentFragment() {
      return wrapNode(native.createFragment());
    }
    getElementById(id) {
      return wrapNullable(native.getById(this._id, String(id)));
    }
    getElementsByTagName(tag) {
      return wrapIdList(JSON.parse(native.getByTagJson(this._id, String(tag))));
    }
    getElementsByClassName(cls) {
      return wrapIdList(JSON.parse(native.getByClassJson(this._id, String(cls))));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(this._id, String(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(JSON.parse(native.queryAllJson(this._id, String(sel))));
    }
  }

  function wrapNode(id) {
    const cached = nodeCache.get(id);
    if (cached) return cached;
    const info = JSON.parse(native.getNodeInfoJson(id));
    let inst;
    if (info.nodeType === 9) {
      inst = new Document(id);
    } else if (info.nodeType === 1) {
      inst = new HTMLElement(id, info.tag);
    } else if (info.nodeType === 3) {
      inst = new Text(id);
    } else if (info.nodeType === 8) {
      inst = new Comment(id);
    } else {
      inst = new DocumentFragment(id);
    }
    nodeCache.set(id, inst);
    return inst;
  }

  // 挂载 Window / EventTarget 能力与虚拟时钟定时器（零真实睡眠、确定性结算动画）。
  const windowEvents = new EventTarget();
  global.addEventListener = windowEvents.addEventListener.bind(windowEvents);
  global.removeEventListener = windowEvents.removeEventListener.bind(windowEvents);
  global.dispatchEvent = windowEvents.dispatchEvent.bind(windowEvents);

  global.window = global;
  global.self = global;
  global.top = global;
  global.parent = global;
  global.innerWidth = 360;
  global.innerHeight = 640;
  global.pageXOffset = 0;
  global.pageYOffset = 0;
  global.scrollTo = function () {};
  global.navigator = { userAgent: 'fushi-layout', language: 'en-US', languages: ['en-US'] };
  global.location = {
    _href: 'about:blank',
    get href() {
      return this._href;
    },
    set href(val) {
      const s = String(val);
      if (s.startsWith('entry://') || s.startsWith('sound://')) {
        native.emitHostAction(s);
      }
    },
    protocol: 'about:',
    hostname: '',
    pathname: 'blank',
    search: '',
    hash: '',
  };

  global.EventTarget = EventTarget;
  global.Node = Node;
  global.Element = Element;
  global.HTMLElement = HTMLElement;
  global.Document = Document;
  global.DocumentFragment = DocumentFragment;
  global.Text = Text;
  global.Comment = Comment;
  global.DOMTokenList = DOMTokenList;
  global.Event = Event;
  global.CustomEvent = CustomEvent;

  global.document = wrapNode(0);

  global.getComputedStyle = function (el) {
    if (!el || typeof el._id !== 'number') {
      return createComputedStyleProxy({});
    }
    const raw = JSON.parse(native.getComputedStyleJson(el._id));
    return createComputedStyleProxy(raw);
  };

  Date.now = function () {
    return native.nowMs();
  };

  function scheduleCallback(fn, delayMs, repeat, extraArgs) {
    if (typeof fn !== 'function') return 0;
    const delay = Math.max(0, Number(delayMs) || 0);
    const id = native.scheduleTimer(delay, Boolean(repeat));
    timerCallbacks.set(id, { fn, repeat: Boolean(repeat), args: extraArgs });
    return id;
  }

  global.setTimeout = function (fn, delayMs, ...args) {
    return scheduleCallback(fn, delayMs, false, args);
  };
  global.clearTimeout = function (id) {
    timerCallbacks.delete(Number(id));
    native.cancelTimer(Number(id));
  };
  global.setInterval = function (fn, delayMs, ...args) {
    const interval = Math.max(16, Number(delayMs) || 16);
    return scheduleCallback(fn, interval, true, args);
  };
  global.clearInterval = function (id) {
    timerCallbacks.delete(Number(id));
    native.cancelTimer(Number(id));
  };
  global.requestAnimationFrame = function (fn) {
    return scheduleCallback(fn, 16, false, []);
  };
  global.cancelAnimationFrame = function (id) {
    timerCallbacks.delete(Number(id));
    native.cancelTimer(Number(id));
  };

  // 内部生命周期入口（由 Rust ScriptRuntime 驱动）。
  global.__fl_internal = {
    setReadyState(state) {
      readyStateValue = String(state);
    },
    fireDomContentLoaded() {
      readyStateValue = 'interactive';
      global.document.dispatchEvent(new Event('DOMContentLoaded', { bubbles: true }));
    },
    fireLoad() {
      readyStateValue = 'complete';
      global.dispatchEvent(new Event('load', { bubbles: false }));
    },
    clickSelector(selector) {
      const target = global.document.querySelector(String(selector));
      if (!target) return false;
      target.click();
      return true;
    },
    invokeTimer(id, nowMs) {
      const entry = timerCallbacks.get(id);
      if (!entry) return;
      if (!entry.repeat) timerCallbacks.delete(id);
      const args = entry.args.length > 0 ? entry.args : [nowMs];
      entry.fn.apply(global, args);
    },
  };
})(globalThis);
