'use strict';
// Minimal BrightScript evaluator for the Roku files under test.
//
// There is no Roku device or BrightScript runtime in this environment, so
// this walks the AST that the Roku project's own compiler (brighterscript,
// from clients/tv-roku/node_modules) produces for the real .bs files and
// executes it. The product code is never copied or re-implemented here;
// only the SceneGraph platform (nodes, fields, timers, tasks, registry) is
// stubbed.
//
// It is intentionally strict where a real Roku would crash or log a
// warning: reading an uninitialized variable, dotting into invalid,
// comparing mismatched types, setting a node field that is not declared,
// or setting a node field with the wrong type all fail the run.

const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const { installRokuDependencies } = require('./dependencies');

const ROOT = path.resolve(__dirname, '..', '..', '..');
const ROKU = path.join(ROOT, 'clients', 'tv-roku');

function loadBrighterscript() {
  const modPath = path.join(ROKU, 'node_modules', 'brighterscript');
  installRokuDependencies();
  try {
    return require(modPath);
  } catch (error) {
    throw new Error(
      `brighterscript is not installed at ${modPath} (run npm ci in clients/tv-roku): ${error.message}`
    );
  }
}

class BrsRuntimeError extends Error {}

class ReturnSignal {
  constructor(value) {
    this.value = value;
  }
}
const EXIT_FOR = { exit: 'for' };
const EXIT_WHILE = { exit: 'while' };

// roAssociativeArray: case-insensitive lookups, case-preserving keys,
// Keys() in lexicographic order.
class AA {
  constructor(entries) {
    this.map = new Map();
    if (entries) {
      for (const [k, v] of Object.entries(entries)) this.set(k, v);
    }
  }
  get(k) {
    const e = this.map.get(String(k).toLowerCase());
    return e === undefined ? null : e.value;
  }
  has(k) {
    return this.map.has(String(k).toLowerCase());
  }
  set(k, v) {
    const lk = String(k).toLowerCase();
    const e = this.map.get(lk);
    if (e) e.value = v;
    else this.map.set(lk, { key: String(k), value: v });
  }
  delete(k) {
    return this.map.delete(String(k).toLowerCase());
  }
  keys() {
    return [...this.map.values()].map((e) => e.key).sort();
  }
}

function fromJson(value) {
  if (value === null || value === undefined) return null;
  if (Array.isArray(value)) return value.map(fromJson);
  if (typeof value === 'object') {
    const aa = new AA();
    for (const [k, v] of Object.entries(value)) aa.set(k, fromJson(v));
    return aa;
  }
  return value;
}

function byteArray() {
  const array = { bytes: Buffer.alloc(0) };
  array.brsMethods = {
    fromasciistring: (text) => {
      array.bytes = Buffer.from(text);
      return null;
    },
    count: () => array.bytes.length,
  };
  return array;
}

function digest() {
  let hash;
  return { brsMethods: {
    setup: (name) => {
      hash = name;
      return 0;
    },
    process: (array) => crypto.createHash(hash).update(array.bytes).digest('hex'),
  } };
}

function typeName(v) {
  if (v === null) return 'invalid';
  if (typeof v === 'boolean') return 'boolean';
  if (typeof v === 'number') return 'number';
  if (typeof v === 'string') return 'string';
  if (Array.isArray(v)) return 'roArray';
  if (v instanceof AA) return 'roAssociativeArray';
  if (v instanceof Node) return 'roSGNode';
  return typeof v;
}

const GROUP_FIELDS = {
  id: 'string',
  visible: 'boolean',
  translation: 'array',
  opacity: 'float',
  rotation: 'float',
  scale: 'array',
};
const NODE_FIELDS = {
  Group: { ...GROUP_FIELDS, clippingRect: 'array' },
  SeasonsScreen: { ...GROUP_FIELDS, appState: 'node', screenData: 'assocarray' },
  DashboardScreen: { ...GROUP_FIELDS, appState: 'node', screenData: 'assocarray' },
  BuzzScreen: { ...GROUP_FIELDS, appState: 'node', screenData: 'assocarray' },
  BuzzTask: { control: 'string', baseUrl: 'string', authToken: 'string', action: 'string', sessionId: 'string', value: 'string', mediaId: 'string', buzzResult: 'assocarray' },
  BusySpinner: { ...GROUP_FIELDS, poster: 'node', control: 'string' },
  ServerCodeText: { ...GROUP_FIELDS, shown: 'assocarray', textWidth: 'float' },
  ServerCodeTask: { control: 'string', deviceName: 'string', deviceId: 'string', knownFingerprint: 'string', issued: 'assocarray', shown: 'assocarray', approval: 'assocarray', notice: 'string', enteredAddress: 'string', addressResult: 'assocarray' },
  ServerCheckTask: { control: 'string', operation: 'string', connection: 'assocarray', authToken: 'string', prepare: 'boolean', retire: 'boolean', deviceName: 'string', deviceId: 'string', checkResult: 'assocarray' },
  DemoTask: { control: 'string', operation: 'string', deviceName: 'string', deviceId: 'string', demoResult: 'assocarray', cancelRequested: 'boolean' },
  StandardKeyboardDialog: { title: 'string', message: 'array', buttons: 'array', text: 'string', buttonSelected: 'integer', close: 'boolean', wasClosed: 'any' },
  Font: { role: 'string', uri: 'string', size: 'integer' },
  Scene: { dialog: 'node' },
  PosterTile: { ...GROUP_FIELDS, tileWidth: 'float', tileHeight: 'float', scaleRotateCenter: 'array', isFocused: 'boolean', placeholderTitle: 'string', placeholderType: 'string', entryUrl: 'string', authToken: 'string' },
  LandscapeTile: { ...GROUP_FIELDS, tileWidth: 'float', tileHeight: 'float', placeholderTitle: 'string', entryUrl: 'string', authToken: 'string' },
  Rectangle: { ...GROUP_FIELDS, width: 'float', height: 'float', color: 'string' },
  Label: {
    ...GROUP_FIELDS,
    text: 'string',
    color: 'string',
    width: 'float',
    height: 'float',
    horizAlign: 'string',
    vertAlign: 'string',
    wrap: 'boolean',
    numLines: 'integer',
    maxLines: 'integer',
    font: 'any',
  },
  Video: {
    ...GROUP_FIELDS,
    width: 'float',
    height: 'float',
    content: 'node',
    control: 'string',
    state: 'string',
    position: 'float',
    duration: 'float',
    seek: 'float',
    autoplayAfterSeek: 'boolean',
    errorCode: 'integer',
    notificationInterval: 'float',
    availableAudioTracks: 'array',
    availableSubtitleTracks: 'array',
    enableUI: 'boolean',
  },
  Timer: { id: 'string', control: 'string', fire: 'any', duration: 'float', repeat: 'boolean' },
  SwarmButton: {
    ...GROUP_FIELDS,
    text: 'string',
    buttonWidth: 'float',
    buttonHeight: 'float',
    isFocused: 'boolean',
    rounded: 'boolean',
    isPressed: 'boolean',
    isEnabled: 'boolean',
    iconUri: 'string',
    quiet: 'boolean',
  },
  Poster: { blendColor: 'string', bitmapWidth: 'float', bitmapHeight: 'float', effect: 'any', loadStatus: 'string', loadWidth: 'float', loadHeight: 'float', ...GROUP_FIELDS, uri: 'string', width: 'float', height: 'float', loadDisplayMode: 'string' },
  ContentNode: null, // ContentNode accepts arbitrary content meta-data.
  PlaybackTask: {
    reconnecting: 'boolean',
    id: 'string',
    cancelRequested: 'boolean',
    control: 'string',
    state: 'string',
    functionName: 'string',
    baseUrl: 'string',
    authToken: 'string',
    entryKey: 'string',
    mediaKind: 'string',
    preview: 'boolean',
    h264Only: 'boolean',
    startPositionSecs: 'float',
    sessionIdToStop: 'string',
    operation: 'string',
    negotiateResult: 'assocarray',
  },
  AppState: {
    id: 'string',
    currentScreen: 'string',
    screenData: 'assocarray',
    previousScreen: 'string',
    previousScreenData: 'assocarray',
    authToken: 'string',
    deviceId: 'string',
    deviceName: 'string',
    serverBaseUrl: 'string',
    serverFingerprint: 'string',
    serverName: 'string',
    httpCaPem: 'string',
    mediaLibrary: 'node',
    catalogLoading: 'boolean',
    catalogThumbprint: 'string',
    catalogUnreachable: 'array',
    catalogUnverified: 'boolean',
    catalogTask: 'node',
    exitRequested: 'boolean',
    stopMediaRequested: 'boolean',
    libraryShown: 'boolean',
    playbackShown: 'boolean',
    notification: 'assocarray',
    activeSessionId: 'string',
    activeServerBaseUrl: 'string',
    h264OnlyTitles: 'assocarray',
    browsePreviewRequest: 'assocarray',
    musicRequest: 'assocarray',
  },
  MediaLibrary: {},
  PlayerScreen: { ...GROUP_FIELDS, appState: 'node', screenData: 'assocarray' },
  ToastHost: { ...GROUP_FIELDS, appState: 'node' },
  ArtworkImage: { ...GROUP_FIELDS, url: 'string', authToken: 'string', imageWidth: 'float', imageHeight: 'float', cornerRadius: 'float', cornerColor: 'string', placeholderType: 'string', placeholderTitle: 'string', fetched: 'boolean', ready: 'boolean', failed: 'boolean', pictureUri: 'string' },
  MusicPlayerScreen: { ...GROUP_FIELDS, appState: 'node' },
  MainScene: { deepLink: 'assocarray', exitRequested: 'boolean' },
  BrowsePreview: { ...GROUP_FIELDS, appState: 'node', presentation: 'assocarray' },
};

function typeMatches(type, value) {
  switch (type) {
    case 'any':
      return true;
    case 'string':
      return typeof value === 'string';
    case 'boolean':
      return typeof value === 'boolean';
    case 'float':
    case 'integer':
      return typeof value === 'number';
    case 'node':
      return value === null || value instanceof Node;
    case 'assocarray':
      return value === null || value instanceof AA;
    case 'array':
      return Array.isArray(value);
    default:
      return false;
  }
}

class Node {
  constructor(runtime, type, id) {
    this.runtime = runtime;
    this.type = type;
    this.defs = NODE_FIELDS[type];
    if (this.defs === undefined) throw new BrsRuntimeError(`no stub for node type ${type}`);
    this.fields = new AA();
    this.observers = new Map();
    this.children = [];
    this.history = []; // every [field, value] written by product code
    if (id) this.fields.set('id', id);
  }
  fieldType(name) {
    if (this.defs === null) return 'any';
    const key = Object.keys(this.defs).find((k) => k.toLowerCase() === String(name).toLowerCase());
    return key === undefined ? undefined : this.defs[key];
  }
  getField(name) {
    return this.fields.get(name);
  }
  // Product-code writes: strict about undeclared fields and type mismatches,
  // which a real Roku logs as a warning and silently ignores.
  setField(name, value) {
    const type = this.fieldType(name);
    if (type === undefined) {
      this.runtime.warnings.push(`set undeclared field '${name}' on ${this.type}#${this.getField('id')}`);
      return;
    }
    if (!typeMatches(type, value)) {
      this.runtime.warnings.push(
        `type mismatch setting '${name}' (${type}) on ${this.type}#${this.getField('id')} to ${typeName(value)}`
      );
      return;
    }
    this.fields.set(name, value);
    this.history.push([name, value]);
  }
  // Platform-side writes from the harness (video position, task results).
  platformSet(name, value) {
    this.fields.set(name, value);
    const handlers = this.observers.get(String(name).toLowerCase()) || [];
    // A copy, because a handler can stop observing.
    for (const handler of [...handlers]) this.runtime.invokeHandler(handler);
  }
  findNode(id) {
    for (const child of this.children) {
      if (String(child.getField('id')) === id) return child;
      const deeper = child.findNode(id);
      if (deeper) return deeper;
    }
    return null;
  }
  written(name) {
    return this.history.filter(([n]) => n.toLowerCase() === name.toLowerCase()).map(([, v]) => v);
  }
}

function numberText(token) {
  let text = token.text;
  if (/^&h/i.test(text)) return parseInt(text.slice(2).replace(/&$/, ''), 16);
  text = text.replace(/[%!#&]$/, '');
  return Number(text);
}

function stripQuotes(text) {
  if (text.startsWith('"') && text.endsWith('"')) return text.slice(1, -1).replace(/""/g, '"');
  return text;
}

function regex(pattern, flags) {
  return {
    brsMethods: {
      ismatch: (text) => new RegExp(pattern, flags).test(text),
      match: (text) => [...(new RegExp(pattern, flags).exec(text) || [])].filter((part) => part !== undefined),
      replaceall: (text, by) => text.replace(new RegExp(pattern, `${flags}g`), by),
    },
  };
}

class Interpreter {
  constructor() {
    const bs = loadBrighterscript();
    this.Parser = bs.Parser;
    this.ParseMode = bs.ParseMode;
    this.functions = new Map(); // lowercase qualified name -> record
    this.consts = new Map(); // lowercase qualified name -> value
    this.natives = new Map(); // lowercase qualified name -> JS function
    this.warnings = [];
    this.calls = []; // trace of user function names, for debugging
  }

  loadFile(relativePath) {
    const file = path.join(ROKU, 'src', relativePath);
    const text = fs.readFileSync(file, 'utf8');
    const result = this.Parser.parse(text, { mode: this.ParseMode.BrighterScript });
    const errors = result.diagnostics.filter((d) => d.severity === 1 || d.severity === undefined);
    if (errors.length) {
      throw new BrsRuntimeError(
        `${relativePath} does not parse: ${errors.map((d) => d.message).join('; ')}`
      );
    }
    this.register(result.ast.statements, '', relativePath);
  }

  register(statements, ns, file) {
    for (const stmt of statements) {
      const kind = stmt.constructor.name;
      if (kind === 'FunctionStatement') {
        const name = (ns ? ns + '.' : '') + stmt.name.text.toLowerCase();
        this.functions.set(name, { name, ns, func: stmt.func, file, display: stmt.name.text });
      } else if (kind === 'NamespaceStatement') {
        const nsName = stmt.getName(this.ParseMode.BrighterScript).toLowerCase();
        this.register(stmt.body.statements, nsName, file);
      } else if (kind === 'ConstStatement') {
        const name = (ns ? ns + '.' : '') + stmt.name.toLowerCase();
        this.consts.set(name, this.evaluate(stmt.value, { locals: new Map(), ns, m: null }));
      } else if (kind === 'ImportStatement' || kind === 'CommentStatement') {
        continue;
      } else {
        throw new BrsRuntimeError(`unsupported top-level ${kind} in ${file}`);
      }
    }
  }

  defineNative(qualifiedName, fn) {
    this.natives.set(qualifiedName.toLowerCase(), fn);
  }

  resolveFunction(name, ns) {
    const lower = name.toLowerCase();
    const candidates = [];
    if (ns) {
      const parts = ns.split('.');
      for (let i = parts.length; i > 0; i--) candidates.push(parts.slice(0, i).join('.') + '.' + lower);
    }
    candidates.push(lower);
    for (const c of candidates) {
      if (this.natives.has(c)) return { native: this.natives.get(c), name: c };
      if (this.functions.has(c)) return this.functions.get(c);
    }
    return null;
  }

  resolveConst(name, ns) {
    const lower = name.toLowerCase();
    if (ns) {
      const parts = ns.split('.');
      for (let i = parts.length; i > 0; i--) {
        const c = parts.slice(0, i).join('.') + '.' + lower;
        if (this.consts.has(c)) return { found: true, value: this.consts.get(c) };
      }
    }
    if (this.consts.has(lower)) return { found: true, value: this.consts.get(lower) };
    return { found: false };
  }

  callByName(name, args, m) {
    const fn = this.resolveFunction(name, '');
    if (!fn) throw new BrsRuntimeError(`function ${name} is not defined`);
    return this.invoke(fn, args, m);
  }

  invoke(fn, args, m) {
    if (fn.native) return fn.native(...args);
    this.calls.push(fn.display);
    const params = fn.func.parameters;
    if (args.length > params.length) {
      throw new BrsRuntimeError(`${fn.display}: too many arguments (${args.length})`);
    }
    const frame = { locals: new Map(), ns: fn.ns, m };
    params.forEach((param, index) => {
      let value;
      if (index < args.length) value = args[index];
      else if (param.defaultValue) value = this.evaluate(param.defaultValue, frame);
      else throw new BrsRuntimeError(`${fn.display}: missing argument ${param.name.text}`);
      value = this.coerce(value, param.typeToken && param.typeToken.text, `${fn.display}(${param.name.text})`);
      frame.locals.set(param.name.text.toLowerCase(), value);
    });
    const isSub = fn.func.functionType && fn.func.functionType.text.toLowerCase() === 'sub';
    try {
      this.execBlock(fn.func.body, frame);
    } catch (signal) {
      if (signal instanceof ReturnSignal) {
        if (isSub) return null;
        return this.coerce(signal.value, fn.func.returnTypeToken && fn.func.returnTypeToken.text, `${fn.display} return`);
      }
      throw signal;
    }
    return null;
  }

  coerce(value, typeText, where) {
    const type = (typeText || 'dynamic').toLowerCase();
    switch (type) {
      case 'dynamic':
      case 'object':
      case 'void':
        return value;
      case 'integer':
      case 'longinteger':
        if (typeof value !== 'number') throw new BrsRuntimeError(`Type Mismatch: ${where} expects ${type}, got ${typeName(value)}`);
        return Math.trunc(value);
      case 'float':
      case 'double':
        if (typeof value !== 'number') throw new BrsRuntimeError(`Type Mismatch: ${where} expects ${type}, got ${typeName(value)}`);
        return value;
      case 'string':
        if (typeof value !== 'string') throw new BrsRuntimeError(`Type Mismatch: ${where} expects string, got ${typeName(value)}`);
        return value;
      case 'boolean':
        if (typeof value !== 'boolean') throw new BrsRuntimeError(`Type Mismatch: ${where} expects boolean, got ${typeName(value)}`);
        return value;
      default:
        return value;
    }
  }

  execBlock(block, frame) {
    for (const stmt of block.statements) this.execute(stmt, frame);
  }

  assignTarget(expr, value, frame) {
    const kind = expr.constructor.name;
    if (kind === 'VariableExpression') frame.locals.set(expr.name.text.toLowerCase(), value);
    else if (kind === 'DottedGetExpression') this.setMember(this.evaluate(expr.obj, frame), expr.name.text, value);
    else if (kind === 'IndexedGetExpression') this.setIndex(this.evaluate(expr.obj, frame), this.evaluate(expr.index, frame), value);
    else throw new BrsRuntimeError(`cannot assign to ${kind}`);
  }

  execute(stmt, frame) {
    const kind = stmt.constructor.name;
    switch (kind) {
      case 'AssignmentStatement': {
        const name = stmt.name.text.toLowerCase();
        if (name === 'm') throw new BrsRuntimeError('cannot reassign m');
        frame.locals.set(name, this.evaluate(stmt.value, frame));
        return;
      }
      case 'DottedSetStatement':
        this.setMember(this.evaluate(stmt.obj, frame), stmt.name.text, this.evaluate(stmt.value, frame));
        return;
      case 'IndexedSetStatement':
        this.setIndex(this.evaluate(stmt.obj, frame), this.evaluate(stmt.index, frame), this.evaluate(stmt.value, frame));
        return;
      case 'ExpressionStatement':
        this.evaluate(stmt.expression, frame);
        return;
      case 'IfStatement': {
        const condition = this.evaluate(stmt.condition, frame);
        if (typeof condition !== 'boolean') throw new BrsRuntimeError(`Type Mismatch: if condition is ${typeName(condition)}`);
        if (condition) this.execBlock(stmt.thenBranch, frame);
        else if (stmt.elseBranch) {
          if (stmt.elseBranch.constructor.name === 'IfStatement') this.execute(stmt.elseBranch, frame);
          else this.execBlock(stmt.elseBranch, frame);
        }
        return;
      }
      case 'ForStatement': {
        this.execute(stmt.counterDeclaration, frame);
        const counter = stmt.counterDeclaration.name.text.toLowerCase();
        const final = this.evaluate(stmt.finalValue, frame);
        const step = stmt.increment ? this.evaluate(stmt.increment, frame) : 1;
        while (step >= 0 ? frame.locals.get(counter) <= final : frame.locals.get(counter) >= final) {
          try {
            this.execBlock(stmt.body, frame);
          } catch (signal) {
            if (signal === EXIT_FOR) break;
            throw signal;
          }
          frame.locals.set(counter, frame.locals.get(counter) + step);
        }
        return;
      }
      case 'ForEachStatement': {
        const target = this.evaluate(stmt.target, frame);
        let items;
        if (Array.isArray(target)) items = [...target];
        else if (target instanceof AA) items = target.keys();
        else throw new BrsRuntimeError(`for each over ${typeName(target)}`);
        const item = stmt.item.text.toLowerCase();
        for (const value of items) {
          frame.locals.set(item, value);
          try {
            this.execBlock(stmt.body, frame);
          } catch (signal) {
            if (signal === EXIT_FOR) break;
            throw signal;
          }
        }
        return;
      }
      case 'WhileStatement': {
        for (;;) {
          const condition = this.evaluate(stmt.condition, frame);
          if (typeof condition !== 'boolean') throw new BrsRuntimeError(`Type Mismatch: while condition is ${typeName(condition)}`);
          if (!condition) break;
          try {
            this.execBlock(stmt.body, frame);
          } catch (signal) {
            if (signal === EXIT_WHILE) break;
            throw signal;
          }
        }
        return;
      }
      case 'ReturnStatement':
        throw new ReturnSignal(stmt.value ? this.evaluate(stmt.value, frame) : null);
      case 'IncrementStatement': {
        const current = this.evaluate(stmt.value, frame);
        if (typeof current !== 'number') throw new BrsRuntimeError('++/-- on non-number');
        this.assignTarget(stmt.value, current + (stmt.operator.text === '++' ? 1 : -1), frame);
        return;
      }
      case 'ExitForStatement':
        throw EXIT_FOR;
      case 'ExitWhileStatement':
        throw EXIT_WHILE;
      case 'CommentStatement':
      case 'PrintStatement':
        return;
      default:
        throw new BrsRuntimeError(`unsupported statement ${kind}`);
    }
  }

  dottedName(expr) {
    const kind = expr.constructor.name;
    if (kind === 'VariableExpression') return [expr.name.text];
    if (kind === 'DottedGetExpression') {
      const left = this.dottedName(expr.obj);
      return left ? [...left, expr.name.text] : null;
    }
    return null;
  }

  isBound(name, frame) {
    const lower = name.toLowerCase();
    return lower === 'm' || frame.locals.has(lower) || this.resolveConst(lower, frame.ns).found;
  }

  evaluate(expr, frame) {
    const kind = expr.constructor.name;
    switch (kind) {
      case 'LiteralExpression': {
        const token = expr.token;
        switch (token.kind) {
          case 'StringLiteral':
            return stripQuotes(token.text);
          case 'True':
            return true;
          case 'False':
            return false;
          case 'Invalid':
            return null;
          case 'IntegerLiteral':
          case 'LongIntegerLiteral':
          case 'FloatLiteral':
          case 'DoubleLiteral':
            return numberText(token);
          default:
            throw new BrsRuntimeError(`unsupported literal ${token.kind}`);
        }
      }
      case 'GroupingExpression':
        return this.evaluate(expr.expression, frame);
      case 'VariableExpression': {
        const name = expr.name.text.toLowerCase();
        if (name === 'm') return frame.m;
        if (frame.locals.has(name)) return frame.locals.get(name);
        const constant = this.resolveConst(name, frame.ns);
        if (constant.found) return constant.value;
        throw new BrsRuntimeError(`use of uninitialized variable '${expr.name.text}'`);
      }
      case 'DottedGetExpression': {
        const parts = this.dottedName(expr);
        if (parts && !this.isBound(parts[0], frame)) {
          const constant = this.resolveConst(parts.join('.'), '');
          if (constant.found) return constant.value;
        }
        return this.getMember(this.evaluate(expr.obj, frame), expr.name.text);
      }
      case 'IndexedGetExpression':
        return this.getIndex(this.evaluate(expr.obj, frame), this.evaluate(expr.index, frame));
      case 'ArrayLiteralExpression':
        return expr.elements
          .filter((e) => e.constructor.name !== 'CommentStatement')
          .map((e) => this.evaluate(e, frame));
      case 'AALiteralExpression': {
        const aa = new AA();
        for (const member of expr.elements) {
          if (member.constructor.name !== 'AAMemberExpression') continue;
          aa.set(stripQuotes(member.keyToken.text), this.evaluate(member.value, frame));
        }
        return aa;
      }
      case 'UnaryExpression': {
        const operand = this.evaluate(expr.right, frame);
        const op = expr.operator.text.toLowerCase();
        if (op === 'not') {
          if (typeof operand !== 'boolean') throw new BrsRuntimeError(`Type Mismatch: not ${typeName(operand)}`);
          return !operand;
        }
        if (op === '-') {
          if (typeof operand !== 'number') throw new BrsRuntimeError(`Type Mismatch: -${typeName(operand)}`);
          return -operand;
        }
        throw new BrsRuntimeError(`unsupported unary ${op}`);
      }
      case 'BinaryExpression':
        return this.binary(expr, frame);
      case 'CallExpression':
        return this.call(expr, frame);
      default:
        throw new BrsRuntimeError(`unsupported expression ${kind}`);
    }
  }

  binary(expr, frame) {
    const op = expr.operator.text.toLowerCase();
    if (op === 'and' || op === 'or') {
      const left = this.evaluate(expr.left, frame);
      if (typeof left !== 'boolean') throw new BrsRuntimeError(`Type Mismatch: ${typeName(left)} ${op}`);
      if (op === 'and' && !left) return false;
      if (op === 'or' && left) return true;
      const right = this.evaluate(expr.right, frame);
      if (typeof right !== 'boolean') throw new BrsRuntimeError(`Type Mismatch: ${op} ${typeName(right)}`);
      return right;
    }
    const left = this.evaluate(expr.left, frame);
    const right = this.evaluate(expr.right, frame);
    const mismatch = () =>
      new BrsRuntimeError(`Type Mismatch: ${typeName(left)} ${op} ${typeName(right)} at line ${expr.range.start.line + 1}`);
    if (op === '=' || op === '<>') {
      let equal;
      if (left === null || right === null) equal = left === right;
      else if (typeof left !== typeof right) throw mismatch();
      else if (typeof left === 'object') throw mismatch();
      else equal = left === right;
      return op === '=' ? equal : !equal;
    }
    if (['<', '>', '<=', '>='].includes(op)) {
      if (!((typeof left === 'number' && typeof right === 'number') || (typeof left === 'string' && typeof right === 'string'))) {
        throw mismatch();
      }
      switch (op) {
        case '<':
          return left < right;
        case '>':
          return left > right;
        case '<=':
          return left <= right;
        default:
          return left >= right;
      }
    }
    if (op === '+') {
      if (typeof left === 'string' && typeof right === 'string') return left + right;
      if (typeof left === 'number' && typeof right === 'number') return left + right;
      throw mismatch();
    }
    if (typeof left !== 'number' || typeof right !== 'number') throw mismatch();
    switch (op) {
      case '-':
        return left - right;
      case '*':
        return left * right;
      case '/':
        return left / right;
      case '\\':
        return Math.trunc(left / right);
      case 'mod':
        return left % right;
      case '^':
        return Math.pow(left, right);
      default:
        throw new BrsRuntimeError(`unsupported operator ${op}`);
    }
  }

  call(expr, frame) {
    const args = () => expr.args.map((a) => this.evaluate(a, frame));
    const callee = expr.callee;
    const calleeKind = callee.constructor.name;
    if (calleeKind === 'VariableExpression') {
      const name = callee.name.text;
      const builtin = this.builtin(name);
      if (builtin) return builtin(...args());
      const fn = this.resolveFunction(name, frame.ns);
      if (!fn) throw new BrsRuntimeError(`Function Call Operator ( ) attempted on non-function '${name}'`);
      return this.invoke(fn, args(), frame.m);
    }
    if (calleeKind === 'DottedGetExpression') {
      const parts = this.dottedName(callee);
      if (parts && !this.isBound(parts[0], frame)) {
        const fn = this.resolveFunction(parts.join('.'), '');
        if (!fn) throw new BrsRuntimeError(`no function ${parts.join('.')}`);
        return this.invoke(fn, args(), frame.m);
      }
      const target = this.evaluate(callee.obj, frame);
      return this.method(target, callee.name.text, args());
    }
    throw new BrsRuntimeError(`unsupported callee ${calleeKind}`);
  }

  builtin(name) {
    switch (name.toLowerCase()) {
      case 'type':
        return (value) => {
          if (typeof value === 'boolean') return 'Boolean';
          if (typeof value === 'string') return 'String';
          return typeName(value);
        };
      case 'abs':
        return (x) => {
          if (typeof x !== 'number') throw new BrsRuntimeError(`Type Mismatch: Abs(${typeName(x)})`);
          return Math.abs(x);
        };
      case 'int':
        return (x) => {
          if (typeof x !== 'number') throw new BrsRuntimeError(`Type Mismatch: Int(${typeName(x)})`);
          return Math.floor(x);
        };
      case 'lcase':
        return (s) => {
          if (typeof s !== 'string') throw new BrsRuntimeError(`Type Mismatch: LCase(${typeName(s)})`);
          return s.toLowerCase();
        };
      case 'ucase':
        return (s) => {
          if (typeof s !== 'string') throw new BrsRuntimeError(`Type Mismatch: UCase(${typeName(s)})`);
          return s.toUpperCase();
        };
      case 'len':
        return (s) => {
          if (typeof s !== 'string') throw new BrsRuntimeError(`Type Mismatch: Len(${typeName(s)})`);
          return s.length;
        };
      case 'right':
        return (s, n) => (n <= 0 ? '' : s.slice(-n));
      case 'left':
        return (s, n) => s.slice(0, n);
      case 'mid':
        return (s, start, n) => (n === undefined ? s.slice(start - 1) : s.slice(start - 1, start - 1 + n));
      case 'rnd':
        return (n) => (n === 0 ? Math.random() : 1 + Math.floor(Math.random() * n));
      case 'chr':
        return (code) => String.fromCharCode(code);
      case 'val':
        return (s, radix) => (radix === undefined ? parseFloat(s) : parseInt(s, radix)) || 0;
      case 'parsejson':
        return (text) => fromJson(JSON.parse(text));
      case 'formatjson':
        return (value) => JSON.stringify(value, (_, part) =>
          part instanceof AA ? Object.fromEntries(part.keys().sort().map((key) => [key, part.get(key)])) : part);
      case 'createobject':
        return (kind, nodeType, ...args) => {
          if (kind === 'roRegistrySection' && this.registrySection) return this.registrySection(nodeType);
          if (kind === 'roRegex') return regex(nodeType, args[0]);
          if (kind === 'roByteArray') return byteArray();
          if (kind === 'roEVPDigest') return digest();
          // Platform objects a test supplies, e.g. roDeviceInfo.
          if (this.objectFactory && kind !== 'roSGNode') return this.objectFactory(kind);
          if (kind !== 'roSGNode') throw new BrsRuntimeError(`CreateObject(${kind}) not stubbed`);
          return this.createNode(nodeType);
        };
      default:
        return null;
    }
  }

  createNode(nodeType) {
    if (!this.nodeFactory) throw new BrsRuntimeError('no node factory');
    return this.nodeFactory(nodeType);
  }

  getMember(target, name) {
    if (target instanceof AA) return target.get(name);
    if (target instanceof Node) return target.getField(name);
    if (target && target.brsField) return target.brsField(name);
    throw new BrsRuntimeError(`'Dot' Operator attempted on ${typeName(target)} (.${name})`);
  }

  setMember(target, name, value) {
    if (target instanceof AA) return target.set(name, value);
    if (target instanceof Node) return target.setField(name, value);
    throw new BrsRuntimeError(`'Dot' assignment on ${typeName(target)} (.${name})`);
  }

  getIndex(target, index) {
    if (Array.isArray(target)) {
      if (typeof index !== 'number') throw new BrsRuntimeError('array index is not a number');
      const v = target[Math.trunc(index)];
      return v === undefined ? null : v;
    }
    if (target instanceof AA) return target.get(index);
    if (target instanceof Node) return target.getField(index);
    throw new BrsRuntimeError(`index on ${typeName(target)}`);
  }

  setIndex(target, index, value) {
    if (Array.isArray(target)) {
      target[Math.trunc(index)] = value;
      return;
    }
    if (target instanceof AA) return target.set(index, value);
    if (target instanceof Node) return target.setField(index, value);
    throw new BrsRuntimeError(`indexed assignment on ${typeName(target)}`);
  }

  method(target, name, args) {
    const lower = name.toLowerCase();
    if (target && target.brsMethods && target.brsMethods[lower]) return target.brsMethods[lower](...args);
    if (typeof target === 'number') {
      if (lower === 'tostr') return Number.isInteger(target) ? String(target) : String(Math.fround(target));
    } else if (typeof target === 'string') {
      if (lower === 'tostr') return target;
      if (lower === 'len') return target.length;
      if (lower === 'trim') return target.trim();
      if (lower === 'split') return target.split(args[0]);
      if (lower === 'replace') return target.split(args[0]).join(args[1]);
    } else if (Array.isArray(target)) {
      switch (lower) {
        case 'push':
          target.push(args[0]);
          return null;
        case 'append':
          target.push(...args[0]);
          return null;
        case 'count':
          return target.length;
        case 'join':
          return target.join(args[0]);
        case 'clear':
          target.length = 0;
          return null;
        case 'pop':
          return target.length ? target.pop() : null;
        case 'isempty':
          return target.length === 0;
        case 'peek':
          return target.length ? target[target.length - 1] : null;
        default:
          break;
      }
    } else if (target instanceof AA) {
      switch (lower) {
        case 'doesexist':
          return target.has(args[0]);
        case 'keys':
          return target.keys();
        case 'count':
          return target.map.size;
        case 'delete':
          return target.delete(args[0]);
        case 'lookup':
          return target.get(args[0]);
        case 'addreplace':
          target.set(args[0], args[1]);
          return null;
        case 'isempty':
          return target.map.size === 0;
        default:
          break;
      }
    } else if (target instanceof Node) {
      switch (lower) {
        case 'findnode':
          return target.findNode(args[0]);
        case 'appendchild':
          target.children.push(args[0]);
          args[0].parent = target;
          return true;
        case 'removechild': {
          const index = target.children.indexOf(args[0]);
          if (index < 0) return false;
          target.children.splice(index, 1);
          args[0].parent = null;
          return true;
        }
        case 'getparent':
          return target.parent || null;
        case 'getscene':
          return target.scene || null;
        case 'getchild':
          return target.children[args[0]] || null;
        case 'getchildcount':
          return target.children.length;
        case 'removechildrenindex':
          target.children.splice(args[1], args[0]);
          return true;
        case 'unobservefield':
          target.observers.delete(String(args[0]).toLowerCase());
          return true;
        case 'observefield': {
          const key = String(args[0]).toLowerCase();
          if (target.fieldType(args[0]) === undefined) {
            this.warnings.push(`observe undeclared field '${args[0]}' on ${target.type}`);
          }
          if (!target.observers.has(key)) target.observers.set(key, []);
          target.observers.get(key).push(args[1]);
          return true;
        }
        case 'setfocus':
          target.focused = args[0];
          return null;
        case 'hasfield':
          return target.fieldType(args[0]) !== undefined;
        case 'boundingrect': // Nothing is drawn here, so every node measures the same.
          return new AA({ x: 0, y: 0, width: 100, height: 30 });
        case 'callfunc':
          if (!this.onCallFunc) throw new BrsRuntimeError('callFunc not stubbed');
          return this.onCallFunc(target, args[0], args.slice(1));
        default:
          break;
      }
    }
    throw new BrsRuntimeError(`Member function '${name}' not found on ${typeName(target)}`);
  }
}

module.exports = { Interpreter, AA, Node, fromJson, BrsRuntimeError, ROOT, ROKU };
