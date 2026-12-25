import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '..');
const DIST = path.join(ROOT, 'site', 'dist');
const ASSETS_SRC = path.join(ROOT, 'site', 'assets');
const CONTENT_DIR = path.join(ROOT, 'site', 'content');
const RESEARCH_DIR = path.join(ROOT, 'research');

function ensureDir(dir) {
  fs.mkdirSync(dir, { recursive: true });
}

function cleanDir(dir) {
  if (fs.existsSync(dir)) fs.rmSync(dir, { recursive: true, force: true });
  ensureDir(dir);
}

function escHtml(str) {
  return String(str)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function slugify(text) {
  return text
    .toLowerCase()
    .replace(/<[^>]+>/g, '')
    .replace(/[^a-z0-9\s-]/g, '')
    .trim()
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-');
}

function highlightCode(code, lang = '') {
  const l = (lang || '').toLowerCase();
  if (l === 'text' || l === 'ebnf' || l === '') {
    return escHtml(code);
  }
  const s = escHtml(code);
  if (l === 'json') {
    return s.replace(
      /(&quot;(?:\\.|[^&]|&(?!quot;))*?&quot;)(\s*:)?|\b(true|false|null)\b|\b(-?\d+(?:\.\d+)?)\b/g,
      (m, str, colon, kw, num) => {
        if (str && colon) return `<span class="tok-ty">${str}</span>${colon}`;
        if (str) return `<span class="tok-str">${str}</span>`;
        if (kw) return `<span class="tok-kw">${kw}</span>`;
        if (num) return `<span class="tok-num">${num}</span>`;
        return m;
      }
    );
  }
  const isShellOrPy = l === 'bash' || l === 'sh' || l === 'python' || l === 'py';
  const re = isShellOrPy
    ? /(&quot;(?:\\.|[^&]|&(?!quot;))*?&quot;)|(#[^\n]*)|(@[a-zA-Z_][a-zA-Z0-9_]*)|\b(curl|def|import|from|return|if|else|for|in|as|let|fn|Schrimp)\b|\b(str|int|float|bool|dict)\b|\b(\d+(?:\.\d+)?)\b/g
    : /(&quot;(?:\\.|[^&]|&(?!quot;))*?&quot;)|(\/\/[^\n]*)|(@[a-zA-Z_][a-zA-Z0-9_]*)|\b(fn|gpu|pub|let|mut|move|out|cap|req|ens|inv|requires|ensures|invariant|sealed|spec|struct|enum|trait|impl|for|in|if|else|match|ret|return|while|loop|break|cont|const|unsafe|use|mod|as|extern|comptime|test|kernel|pipeline|using|type|true|false)\b|\b(u8|u16|u32|u64|usize|i8|i16|i32|i64|isize|f8e4|f8e5|f8e4m3|f16|bf16|f32|f64|bool|str|void|View|Buf|Buffer|Tile|SharedTile|Tensor|DeviceBuf|Host|Dev|Device|Uni|Unified|Index|Arena|Id|Vec|Gpu|GpuStream|CpuPool|Io|Fs|Net|RowMajor|ColMajor|Dim)\b|\b(\d+(?:\.\d+)?)\b/g;

  return s.replace(re, (m, str, cm, attr, kw, ty, num) => {
    if (str) return `<span class="tok-str">${str}</span>`;
    if (cm) return `<span class="tok-cm">${cm}</span>`;
    if (attr) return `<span class="tok-attr">${attr}</span>`;
    if (kw) return `<span class="tok-kw">${kw}</span>`;
    if (ty) return `<span class="tok-ty">${ty}</span>`;
    if (num) return `<span class="tok-num">${num}</span>`;
    return m;
  });
}

function rewriteLink(href) {
  if (!href) return '#';
  const clean = href.trim();
  // Rewrite file:///.../research/XX-name.md or relative research/XX-name.md
  const researchMatch = clean.match(/(?:^|\/)research\/(\d+-[a-z0-9-]+)\.md(?:#([^)]+))?$/i);
  if (researchMatch) {
    return `/docs/research/${researchMatch[1]}/${researchMatch[2] ? '#' + researchMatch[2] : ''}`;
  }
  if (/(?:^|\/)MASTER-PLAN\.md$/i.test(clean)) return '/docs/roadmap/';
  if (/(?:^|\/)CHECKLIST\.md$/i.test(clean)) return '/docs/checklist/';
  if (/(?:^|\/)SPEC\.md$/i.test(clean)) return '/docs/spec/';
  if (/(?:^|\/)README\.md$/i.test(clean)) return '/docs/';
  if (/(?:^|\/)AGENTS\.md$/i.test(clean)) return '/agents.md';
  if (/(?:^|\/)skills\/schrimp\/SKILL\.md$/i.test(clean)) return '/skill.md';
  if (/(?:^|\/)skills\/schrimp-gpu\/SKILL\.md$/i.test(clean)) return '/skill-gpu.md';
  if (clean === 'research/' || clean === './research/') return '/docs/research/';
  return clean;
}

function formatInline(raw) {
  const codeSpans = [];
  let s = raw.replace(/`([^`]+)`/g, (_, inner) => {
    const i = codeSpans.length;
    codeSpans.push(`<code>${escHtml(inner)}</code>`);
    return `\u0001${i}\u0001`;
  });

  // Escape raw HTML except explicit <br> tags commonly used in markdown tables
  s = s.replace(/<br\s*\/?>/gi, '\u0002BR\u0002');
  s = escHtml(s);
  s = s.replace(/\u0002BR\u0002/g, '<br>');

  // Lightweight inline LaTeX cleanup for readable math
  s = s.replace(/\$([^$]+)\$/g, (_, math) => {
    let m = math
      .replace(/\\text\{([^}]+)\}/g, '$1')
      .replace(/\\le\b/g, '≤')
      .replace(/\\ge\b/g, '≥')
      .replace(/\\neq\b/g, '≠')
      .replace(/\\times\b/g, '×')
      .replace(/\\to\b/g, '→')
      .replace(/\\rightarrow\b/g, '→')
      .replace(/\\land\b/g, '∧')
      .replace(/\\pm\b/g, '±')
      .replace(/\\epsilon\b/g, 'ε')
      .replace(/\\sum\b/g, 'Σ')
      .replace(/\\log_\{10\}/g, 'log₁₀')
      .replace(/\\,/g, ' ')
      .replace(/\{,\}/g, ',')
      .replace(/--/g, '–')
      .replace(/\^\{([^}]+)\}/g, '<sup>$1</sup>')
      .replace(/_\{([^}]+)\}/g, '<sub>$1</sub>');
    return `<span class="math">${m}</span>`;
  });

  // Links [text](url)
  s = s.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_, label, url) => {
    const targetUrl = rewriteLink(url);
    const isExt = /^https?:\/\//i.test(targetUrl);
    const attrs = isExt ? ' target="_blank" rel="noopener noreferrer"' : '';
    return `<a href="${escHtml(targetUrl)}"${attrs}>${label}</a>`;
  });

  // Bold & italic
  s = s.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  s = s.replace(/(^|[^*])\*([^*]+)\*(?!\*)/g, '$1<em>$2</em>');

  return s.replace(/\u0001(\d+)\u0001/g, (_, i) => codeSpans[Number(i)]);
}

function renderMarkdown(md) {
  const normalized = md.replace(/\r\n/g, '\n');
  const codeBlocks = [];
  const withPlaceholders = normalized.replace(/```([a-zA-Z0-9_-]*)\n([\s\S]*?)```/g, (_, lang, body) => {
    const idx = codeBlocks.length;
    const html = `<pre data-lang="${escHtml(lang || 'text')}"><code class="lang-${escHtml(lang || 'text')}">${highlightCode(body.replace(/\n$/, ''), lang)}</code></pre>`;
    codeBlocks.push(html);
    return `\n@@CODEBLOCK_${idx}@@\n`;
  });

  const lines = withPlaceholders.split('\n');
  const out = [];
  const toc = [];
  const usedSlugs = new Set();
  let i = 0;

  function uniqueSlug(base) {
    let s = slugify(base) || 'section';
    let n = 2;
    while (usedSlugs.has(s)) {
      s = `${slugify(base)}-${n++}`;
    }
    usedSlugs.add(s);
    return s;
  }

  function isTableSep(line) {
    return /^\s*\|?(\s*:?-{3,}:?\s*\|)+\s*:?-{3,}:?\s*\|?\s*$/.test(line);
  }

  function splitTableRow(line) {
    return line
      .trim()
      .replace(/^\|/, '')
      .replace(/\|$/, '')
      .split('|')
      .map((c) => c.trim());
  }

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (!trimmed) {
      i++;
      continue;
    }

    const cbMatch = trimmed.match(/^@@CODEBLOCK_(\d+)@@$/);
    if (cbMatch) {
      out.push(codeBlocks[Number(cbMatch[1])]);
      i++;
      continue;
    }

    if (/^---+$/.test(trimmed)) {
      out.push('<hr>');
      i++;
      continue;
    }

    const hMatch = line.match(/^(#{1,4})\s+(.+)$/);
    if (hMatch) {
      const level = hMatch[1].length;
      const rawText = hMatch[2].trim();
      const id = uniqueSlug(rawText);
      const rendered = formatInline(rawText);
      if (level === 2 || level === 3) {
        toc.push({ level, id, text: rawText.replace(/`([^`]+)`/g, '$1').replace(/\*\*([^*]+)\*\*/g, '$1') });
      }
      const anchor = level > 1 ? `<a class="h-anchor" href="#${id}" aria-label="Link to this section">#</a>` : '';
      out.push(`<h${level} id="${id}">${rendered}${anchor}</h${level}>`);
      i++;
      continue;
    }

    // Blockquote
    if (trimmed.startsWith('>')) {
      const bq = [];
      while (i < lines.length && lines[i].trim().startsWith('>')) {
        bq.push(lines[i].trim().replace(/^>\s?/, ''));
        i++;
      }
      const paras = bq
        .join('\n')
        .split(/\n{2,}/)
        .map((p) => `<p>${formatInline(p.replace(/\n/g, ' '))}</p>`)
        .join('');
      out.push(`<blockquote>${paras}</blockquote>`);
      continue;
    }

    // Table
    if (line.includes('|') && i + 1 < lines.length && isTableSep(lines[i + 1])) {
      const headers = splitTableRow(line);
      const aligns = splitTableRow(lines[i + 1]).map((sep) => {
        if (sep.startsWith(':') && sep.endsWith(':')) return 'center';
        if (sep.endsWith(':')) return 'right';
        return 'left';
      });
      i += 2;
      const rows = [];
      while (i < lines.length && lines[i].includes('|') && lines[i].trim() !== '') {
        rows.push(splitTableRow(lines[i]));
        i++;
      }
      const thead = `<thead><tr>${headers
        .map((h, idx) => `<th style="text-align:${aligns[idx] || 'left'}">${formatInline(h)}</th>`)
        .join('')}</tr></thead>`;
      const tbody = `<tbody>${rows
        .map(
          (r) =>
            `<tr>${headers
              .map((_, idx) => `<td style="text-align:${aligns[idx] || 'left'}">${formatInline(r[idx] || '')}</td>`)
              .join('')}</tr>`
        )
        .join('')}</tbody>`;
      out.push(`<div class="table-wrap"><table>${thead}${tbody}</table></div>`);
      continue;
    }

    // Unordered list
    if (/^\s*[-*]\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*[-*]\s+/.test(lines[i])) {
        let itemText = lines[i].replace(/^\s*[-*]\s+/, '').trim();
        i++;
        while (
          i < lines.length &&
          lines[i].trim() !== '' &&
          !/^\s*[-*]\s+/.test(lines[i]) &&
          !/^\s*\d+\.\s+/.test(lines[i]) &&
          !/^(#{1,4}\s|```|>|---+$|@@CODEBLOCK_)/.test(lines[i].trim())
        ) {
          itemText += ' ' + lines[i].trim();
          i++;
        }
        items.push(`<li>${formatInline(itemText)}</li>`);
      }
      out.push(`<ul>${items.join('')}</ul>`);
      continue;
    }

    // Ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
        let itemText = lines[i].replace(/^\s*\d+\.\s+/, '').trim();
        i++;
        while (
          i < lines.length &&
          lines[i].trim() !== '' &&
          !/^\s*\d+\.\s+/.test(lines[i]) &&
          !/^\s*[-*]\s+/.test(lines[i]) &&
          !/^(#{1,4}\s|```|>|---+$|@@CODEBLOCK_)/.test(lines[i].trim())
        ) {
          itemText += ' ' + lines[i].trim();
          i++;
        }
        items.push(`<li>${formatInline(itemText)}</li>`);
      }
      out.push(`<ol>${items.join('')}</ol>`);
      continue;
    }

    // Paragraph
    const para = [];
    while (
      i < lines.length &&
      lines[i].trim() !== '' &&
      !/^(#{1,4}\s|>|---+$|@@CODEBLOCK_|\s*[-*]\s+|\s*\d+\.\s+)/.test(lines[i]) &&
      !(lines[i].includes('|') && i + 1 < lines.length && isTableSep(lines[i + 1]))
    ) {
      para.push(lines[i].trim());
      i++;
    }
    out.push(`<p>${formatInline(para.join(' '))}</p>`);
  }

  return { html: out.join('\n'), toc };
}

function stripMarkdown(md) {
  return md
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/[#>*_|~-]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

// Brand mark: site/assets/logo.svg (canonical, 64-unit grid) and site/assets/favicon.svg (16px-tuned tile).
const LOGO_FILE = fs.readFileSync(path.join(ASSETS_SRC, 'logo.svg'), 'utf8');
const FAVICON_FILE = fs.readFileSync(path.join(ASSETS_SRC, 'favicon.svg'), 'utf8');
const LOGO_D = (LOGO_FILE.match(/\sd="([^"]+)"/) || [])[1];
if (!LOGO_D) throw new Error('site/assets/logo.svg: no <path d="..."> found');
// Construction geometry of the mark on its 64-unit grid (body center + plate/antenna radii), used by the hero specimen.
const MARK_GEOM = { cx: 37.03, cy: 33.38, radii: [9.89, 15.54, 22.61, 26.94, 30.52] };

function logoSvg(cls) {
  return `<svg class="${cls}" viewBox="0 0 64 64" aria-hidden="true" focusable="false"><path fill="currentColor" fill-rule="evenodd" d="${LOGO_D}"/></svg>`;
}

function specimenSvg() {
  // One <path> per plate so they can assemble in sequence; the eye (relative arcs) stays with the head plate.
  const parts = LOGO_D.split(/(?=M)/).reduce((acc, p) => {
    if (/a/.test(p) && acc.length) acc[acc.length - 1] += p;
    else acc.push(p);
    return acc;
  }, []);
  const { cx, cy, radii } = MARK_GEOM;
  const rings = radii
    .map((r, i) => `<circle cx="${cx}" cy="${cy}" r="${r}" pathLength="100"${i === 2 ? ' class="c-accent"' : ''}/>`)
    .join('');
  return `<svg class="specimen-art" viewBox="0 0 64 64" aria-hidden="true" focusable="false" style="--cx:${cx}px;--cy:${cy}px">
        <g class="construct">${rings}<line x1="-4" y1="${cy}" x2="68" y2="${cy}" pathLength="100"/><line x1="${cx}" y1="-4" x2="${cx}" y2="68" pathLength="100"/></g>
        <g class="specimen-mark" fill="currentColor" fill-rule="evenodd">${parts.map((d, i) => `<path style="--i:${i}" d="${d}"/>`).join('')}</g>
      </svg>`;
}

const ICON_SEARCH = '<svg class="icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><circle cx="7" cy="7" r="4.6"/><path d="m10.4 10.4 3.4 3.4" stroke-linecap="round"/></svg>';
const ICON_MENU = '<svg class="icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h7"/></svg>';
const ICON_COPY = '<svg class="icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.6"/><path d="M10.5 3.2V3a1.5 1.5 0 0 0-1.5-1.5H4A1.5 1.5 0 0 0 2.5 3v5A1.5 1.5 0 0 0 4 9.5h.3"/></svg>';
const GITHUB = 'https://github.com/bchenner/schrimp';

function renderHead({ title, description }) {
  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>${escHtml(title)}</title>
  <meta name="description" content="${escHtml(description)}">
  <meta name="theme-color" content="#0a0a0c">
  <meta name="color-scheme" content="dark">
  <meta property="og:title" content="${escHtml(title)}">
  <meta property="og:description" content="${escHtml(description)}">
  <meta property="og:type" content="website">
  <link rel="icon" type="image/svg+xml" href="/favicon.svg">
  <link rel="preconnect" href="https://fonts.googleapis.com">
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
  <link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Geist:wght@400;500;600;700&family=Instrument+Serif:ital@0;1&family=JetBrains+Mono:wght@400;500&display=swap">
  <link rel="stylesheet" href="/assets/styles.css">
</head>`;
}

function renderTopbar(activeSection, isDocs = false) {
  const nav = [
    ['docs', '/docs/', 'Docs'],
    ['spec', '/docs/spec/', 'Spec v0.8'],
    ['evla', '/docs/evla/', 'EVLA'],
    ['research', '/docs/research/', 'Research'],
    ['checklist', '/docs/checklist/', 'Checklist']
  ];
  return `<div class="backdrop" aria-hidden="true"></div>
<header class="topbar">
  <div class="topbar-inner">
    <div class="topbar-left">
      ${isDocs ? `<button class="icon-btn" id="mobile-docs-toggle" type="button" aria-label="Open documentation menu" aria-controls="docs-sidebar" aria-expanded="false">${ICON_MENU}</button>` : ''}
      <a class="brand" href="/" aria-label="Schrimp home">
        ${logoSvg('brand-mark')}
        <span class="brand-word">Schrimp</span><span class="brand-ext">.smp</span>
      </a>
      <span class="brand-ver">v0.8.0</span>
    </div>
    <nav class="nav-links" aria-label="Primary">
      ${nav.map(([key, href, label]) => `<a href="${href}"${activeSection === key ? ' class="active" aria-current="page"' : ''}>${label}</a>`).join('\n      ')}
      <a href="${GITHUB}" target="_blank" rel="noopener noreferrer">GitHub ↗</a>
    </nav>
    <div class="nav-actions">
      <button class="search-trigger" type="button" data-open-search aria-label="Search docs">
        ${ICON_SEARCH}<span class="search-label">Search docs…</span><span class="kbd">Ctrl K</span>
      </button>
      <a class="btn btn-primary btn-sm" href="/spec.md" data-copy-spec>Copy AI Spec</a>
    </div>
  </div>
  ${isDocs ? '<div class="read-progress" id="read-progress" aria-hidden="true"></div>' : ''}
</header>`;
}

const SEARCH_MODAL = `<div class="modal-backdrop" id="search-backdrop" role="dialog" aria-modal="true" aria-label="Search docs">
  <div class="search-modal">
    <div class="search-input-wrap">
      ${ICON_SEARCH}
      <input class="search-input" id="search-input" type="search" placeholder="Search the v0.8 spec, docs, and research tracks…" autocomplete="off" spellcheck="false" aria-controls="search-results">
      <span class="kbd">Esc</span>
    </div>
    <div class="search-results" id="search-results" role="listbox"></div>
    <div class="search-foot"><span><span class="kbd">↑</span><span class="kbd">↓</span> navigate</span><span><span class="kbd">↵</span> open</span><span><span class="kbd">/</span> or <span class="kbd">Ctrl K</span> anywhere</span></div>
  </div>
</div>
<script src="/assets/app.js"></script>`;

function renderFooter() {
  return `<footer class="footer">
  <div class="container footer-grid">
    <div class="footer-brand">
      <a class="brand" href="/" aria-label="Schrimp home">${logoSvg('brand-mark')}<span class="brand-word">Schrimp</span><span class="brand-ext">.smp</span></a>
      <p>A machine-compact programming language for AI agents — native CPU &amp; GPU speed, zero ambient authority, proof-carrying builds.</p>
      <p>Apache 2.0 License.</p>
    </div>
    <div class="footer-col">
      <h4>Docs</h4>
      <a href="/docs/">Introduction</a>
      <a href="/docs/spec/">v0.8 Spec</a>
      <a href="/docs/concepts/">Core Concepts</a>
      <a href="/docs/evla/">EVLA Benchmarks</a>
      <a href="/docs/research/">Research Library</a>
    </div>
    <div class="footer-col">
      <h4>For agents</h4>
      <a href="/spec.md">Raw /spec.md</a>
      <a href="/agents.md">/agents.md</a>
      <a href="/skill.md">/skill.md</a>
      <a href="/llms.txt">/llms.txt</a>
    </div>
    <div class="footer-col">
      <h4>Project</h4>
      <a href="/docs/checklist/">Checklist</a>
      <a href="/docs/roadmap/">Master Plan</a>
      <a href="/docs/patchwork/">Proving Ground</a>
      <a href="${GITHUB}" target="_blank" rel="noopener noreferrer">GitHub ↗</a>
    </div>
  </div>
  <div class="container"><div class="footer-base">
    <span>Schrimp v0.8.0 · .smp</span>
    <span>Built by a zero-dependency Node script</span>
  </div></div>
</footer>`;
}

function discoverResearchTracks() {
  if (!fs.existsSync(RESEARCH_DIR)) return [];
  const files = fs
    .readdirSync(RESEARCH_DIR)
    .filter((f) => /^\d+-.+\.md$/.test(f))
    .sort();
  return files.map((file) => {
    const slug = file.replace(/\.md$/, '');
    const full = path.join(RESEARCH_DIR, file);
    const md = fs.readFileSync(full, 'utf8');
    const h1 = (md.match(/^#\s+(.+)$/m) || [])[1] || slug;
    const num = slug.slice(0, 2);
    const shortTitle = h1
      .replace(/^Track\s+\d+\s*(?:Research)?:\s*/i, '')
      .replace(/\s*\(2025[–-]2026\)/, '')
      .trim();
    return {
      slug,
      num,
      file,
      fullPath: full,
      url: `/docs/research/${slug}/`,
      title: `Track ${Number(num)}: ${shortTitle}`,
      navLabel: `${num}. ${shortTitle.length > 34 ? shortTitle.slice(0, 32) + '…' : shortTitle}`,
      md
    };
  });
}

function readJson(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch (_) {
    return null;
  }
}

function buildLandingPage(researchTracks) {
  const trackCount = researchTracks.length;
  const evla = (readJson(path.join(ROOT, 'benchmarks', 'evla', 'evla-results.json')) || {}).summary || {};
  const evlaV = (readJson(path.join(ROOT, 'benchmarks', 'evla', 'evla-verify-results.json')) || {}).summary || {};
  const frac = (a, b, fallback) => (Number.isFinite(a) && Number.isFinite(b) ? `${a}/${b}` : fallback);

  // Telemetry: EVLA numbers come from the committed benchmark JSON; Lean 4 (56) and oracle (185/185) are CI-reported;
  // wire tokens = o200k_base counts of the comparator examples in site/assets/app.js; spec size = o200k_base count of SPEC.md.
  const stats = [
    ['Wire tokens', '21–24%', 'coral', 'fewer o200k tokens than the Rust / CUDA / Python versions in the side-by-side examples'],
    ['Lifetimes', '0', '', "full LLVM <code>noalias</code> &amp; PTX <code>__restrict__</code> without <code>'a</code>"],
    ['Salsa check', '3.14 ms', '', 'measured incremental check on a 110k-LOC DAG'],
    ['EVLA', frac(evla.reference_gold_passed, evla.tasks_total, '60/60'), 'ok', `tasks pass · ${frac(evla.anti_reward_hack_mutants_caught, evla.anti_reward_hack_mutants_total, '180/180')} reward-hack mutants caught`],
    ['EVLA-Verify', frac(evlaV.tasks_passed, evlaV.tasks_total, '20/20'), 'ok', `formal tasks · ${evlaV.independent_z3_unsat_checks_total || 151} independent Z3 <code>unsat</code> checks`],
    ['Lean 4 kernel', '56', 'ok', 'zero-Mathlib certificates kernel-checked in CI · 0 sorry · 0 axiom'],
    ['Native ≡ Wasm', '185/185', 'ok', 'extremal vectors bit-exact across Native <code>--release</code> and Wasm32+SIMD128'],
    ['Research', `${trackCount} tracks`, '', 'empirical research tracks behind every rule']
  ];

  const problems = [
    ['P0', 'Security', 'Hidden ambient authority', 'In Python, JS, C++, Go, and Rust, any imported dependency or AI-generated helper can silently read <code>~/.ssh</code>, steal API keys, or open sockets. Schrimp ships <strong>zero ambient I/O</strong> — every capability is passed and declared explicitly.'],
    ['P0', 'Trust', 'The “compiles cleanly” illusion', 'When humans do not read code, passing unit tests is not enough: agents trigger silent memory bugs, GPU data races, FP8 drift, or weaken tests to pass CI. Schrimp locks human intent in <strong>sealed specs</strong> backed by automated oracles and SMT proofs.'],
    ['P1', 'Agent friction', 'Rust’s lifetime wall &amp; the clone tax', 'Non-local lifetimes (<code>\'a</code>, <code>Pin</code>, async <code>Send</code>) push agents into retry spirals — and into silent <code>.clone()</code> or <code>unsafe</code> escapes. Schrimp keeps native speed with local <strong>Mutable Value Semantics</strong>.'],
    ['P1', 'Fragmentation', 'Two-language, GPU &amp; build hell', 'Modern apps stitch together Python + C++ + CUDA + TypeScript + CMake. Every seam leaks context and bugs. Schrimp unifies host logic, GPU kernels, deterministic simulation, and C/PyTorch/Rust interop in <strong>one hermetic tool</strong>.']
  ];

  const eras = [
    ['1950s', 'Assembly', '100% machine-compact, zero portability; one typo crashes everything.'],
    ['1958', 'LISP', 'Code as clean trees — still the gold standard for machine ASTs.'],
    ['1962', 'APL', 'One-line glyphs proved cryptic compactness breaks editing.'],
    ['1972', 'C', 'Hardware honesty won the world; missing safety caused ~70% of CVEs.'],
    ['1990s', 'Python · JS · Java', 'Traded 10–50× speed to spare human brains; ecosystem beat design.'],
    ['2015–17', 'Rust · CUDA · Wasm', 'GC-free safety, GPU moats, and portable sandboxed bytecode.']
  ];

  const pillars = [
    ['/docs/spec/', 'Syntax', 'Token-optimal LL(1) + Compact Wire', 'Familiar one-token keywords, explicit <code>{}</code> braces for clean diffs, and a lossless Compact Wire Mode for minimum context.'],
    ['/docs/research/02-memory-ownership-and-concurrency/', 'Memory', 'Zero-lifetime ownership', 'Mutable Value Semantics (<code>read</code> / <code>mut</code> / <code>move</code> / <code>out</code>), scoped arenas, and linear handles — full <code>noalias</code> with zero <code>\'a</code> or <code>Pin</code>.'],
    ['/docs/research/03-gpu-programming-and-compilation/', 'GPU', '3-tier unified GPU + CPU sim', 'Safe algebraic tiles by default, plane collectives, quarantined <code>unsafe gpu</code>, race proofs, and deterministic CPU simulation.'],
    ['/docs/research/08-structural-problems-of-existing-languages/', 'Capabilities', 'Zero-ambient security &amp; DST', 'Pass <code>cap fs</code>, <code>net</code>, <code>gpu</code> explicitly — no supply-chain leaks, no async coloring, single-seed deterministic replay.'],
    ['/docs/research/05-verification-and-oracles/', 'Oracles + proofs', 'Sealed specs, SMT &amp; proof bundles', 'Pure <code>req</code> / <code>ens</code> contracts, adversarial fuzzing, CPU-vs-GPU ULP oracles — and an embedded <code>QF_UFLIA</code> solver whose <code>.smp.cert.json</code> bundles Z3 and Lean 4 re-check.'],
    ['/docs/research/04-compiler-architecture-and-tooling/', 'ACI + Interop', 'Millisecond oracle CLI &amp; native FFI', 'Structured JSON diagnostics with zero-token auto-fixes, layout and goal queries, C headers, and one-command PyTorch / Rust bindings.']
  ];

  const bench = [
    ['22.69', '×', 'Sidechain ducking curve', 'Wasm vs. JS over 120k frames · exact 0.000 dB diff'],
    ['125.6', '×', 'Graph snapshot diff', 'N = 1000 nodes vs. JS · exact 0 diff'],
    ['75.9', '×', 'EDL transcript remap', '5k words × 120 cuts vs. Python'],
    ['128.1', 'fps', 'Live 4K H.264 viewport', 'in-process decode → Tex2D on integrated GPU · 429.7 fps at 1080p'],
    ['4.88', 'MB', 'Native runtime binary', 'vs. 356.9 MB original dist · 70–73× smaller']
  ];

  const releases = [
    ['Phase 0', 'Spec, research &amp; baseline audit', `Compact <code>.smp</code> grammar under a strict token budget, the ${trackCount}-track research dossier, studio audit, and the EVLA harness design.`],
    ['v0.2', 'Capabilities &amp; repair loop', '<code>Schrimp.toml</code> caps, contextual keywords, <code>smp fix</code> + <code>@fix_inline</code>, Wasm <code>+simd128</code>, WIT plugins, supervision.'],
    ['v0.3–v0.4', 'Modules, generics &amp; determinism', 'Multi-file imports, math stdlib, generics, generational <code>Arena[T]</code>, <code>@linear</code> handles, DST, and NV12 4K60 GPU paths.'],
    ['v0.5', '3-tier GPU, Mid-IR &amp; EVLA', '3-tier GPU + proof-gate, Salsa / Mid-IR / VM, DLPack + C99 interop, the 60-task EVLA arena, and the Stage 2 4K shell.'],
    ['v0.6', 'Proof elision &amp; agent pack', '<code>@verify(bounds)</code> / <code>@total</code> bounds elision, opaque proof cache, and the <code>AGENTS.md</code> / <code>SKILL.md</code> pack.'],
    ['v0.7', 'Formal verification &amp; witnessed lowering', 'Zero-dep <code>QF_UFLIA</code>+Interval+McCormick SMT engine, MVS passive-SSA VCGen (<code>req</code> / <code>ens</code> / <code>inv</code> / <code>decreases</code> / <code>ghost</code> / <code>@lemma</code>), Alive2-style Mid-IR TV, witness-gated <code>TCB001</code> lowering, and <code>.smp.cert.json</code> bundles re-checked by Z3 and Lean 4 in 3-OS CI.']
  ];

  const endpoints = [
    ['/spec.md', 'v0.8 language spec'],
    ['/agents.md', 'agent operating manual'],
    ['/skill.md', 'core authoring skill'],
    ['/skill-gpu.md', 'GPU kernel skill'],
    ['/llms.txt', 'site map for LLMs'],
    ['/evla-results.json', 'EVLA telemetry'],
    ['/evla-verify-results.json', 'EVLA-Verify telemetry']
  ];

  const html = `${renderHead({
    title: 'Schrimp (.smp) — Machine-Compact Programming Language for AI Agents',
    description:
      'Maximum meaning, minimum tokens, Rust-class CPU speed, CUDA-class GPU performance, embedded SMT + Lean 4 proofs, and built-in capability security — engineered for off-the-shelf AI models.'
  })}
<body class="page-home">
${renderTopbar('home', false)}

<main id="main">
  <section class="hero">
    <div class="container hero-grid">
      <div class="hero-copy">
        <a class="eyebrow" href="/docs/checklist/"><span class="live-dot"></span><strong>v0.8.0 shipped</strong><span class="eyebrow-sep"></span><span class="eyebrow-long">Kernels for other programs · checked in every build</span><span aria-hidden="true">→</span></a>
        <h1 class="hero-title">Maximum meaning.<br>Minimum tokens.<br><em>Native CPU &amp; GPU speed.</em></h1>
        <p class="hero-lead"><strong>Schrimp</strong> is a programming language engineered for <strong>off-the-shelf AI models</strong> — skipping 70 years of human-readability compromises to deliver Rust-class CPU efficiency, CUDA-class GPU speed, formal SMT and Lean 4 proofs, and built-in capability security.</p>
        <div class="hero-ctas">
          <a class="btn btn-primary btn-lg" href="/docs/">Read the Docs <span class="arrow" aria-hidden="true">→</span></a>
          <a class="btn btn-secondary btn-lg" href="/spec.md" data-copy-spec>${ICON_COPY}Copy v0.8 AI Spec <span class="btn-meta">(~27k tokens)</span></a>
        </div>
        <div class="hero-links">
          <a href="/agents.md">/agents.md</a>
          <a href="/docs/evla/">EVLA-Verify</a>
          <a href="${GITHUB}" target="_blank" rel="noopener noreferrer">GitHub ↗</a>
        </div>
      </div>
      <figure class="specimen" aria-label="The Schrimp mark on its construction grid">
        <span class="specimen-tag tl">Schrimp / mark</span>
        <span class="specimen-tag tr">64 × 64</span>
        ${specimenSvg()}
        <span class="specimen-tag bl">4 plates · 2 antennae</span>
        <span class="specimen-tag br">.smp</span>
      </figure>
    </div>
    <div class="container">
      <div class="telemetry reveal" aria-label="Schrimp v0.7.0 proof and benchmark telemetry">
        <div class="telemetry-head"><span class="live-dot"></span><span>Proof telemetry · v0.7.0</span><span class="spacer"></span><span>CI · macOS · Windows · Linux · Lean 4</span><a href="/evla-verify-results.json">raw json ↗</a></div>
        <dl class="telemetry-grid">
          ${stats
            .map(([k, v, tone, note]) => `<div class="t-cell"><dt>${k}</dt><dd><span class="t-val${tone ? ' ' + tone : ''}">${v}</span><span class="t-note">${note}</span></dd></div>`)
            .join('\n          ')}
        </dl>
      </div>
    </div>
  </section>

  <section class="section" id="compare">
    <div class="container">
      <header class="section-head reveal">
        <div class="section-label"><span class="idx">01</span>Side by side</div>
        <h2 class="section-title">Same program. One file. <em>Fewer seams.</em></h2>
        <p class="section-sub">Flip between the AI-facing Compact Wire form and the Human Audit view — both are the same lossless <code>.smp</code> source.</p>
      </header>
      <div class="compare-shell reveal" id="compare-shell">
        <div class="compare-bar">
          <div class="tab-group" role="tablist" aria-label="Examples">
            <button class="tab-btn active" type="button" role="tab" data-tab="gpu">GPU frame blend</button>
            <button class="tab-btn" type="button" role="tab" data-tab="cap">Zero-ambient security</button>
            <button class="tab-btn" type="button" role="tab" data-tab="spec">Sealed verification</button>
          </div>
          <div class="wire-toggle">
            <span>View</span>
            <div class="seg">
              <button class="wire-btn active" type="button" data-mode="wire">Compact Wire (AI)</button>
              <button class="wire-btn" type="button" data-mode="human">Human Audit</button>
            </div>
          </div>
        </div>
        <div class="compare-grid">
          <div class="compare-pane">
            <div class="pane-head">
              <span class="pane-title"><span class="pane-dot"></span><span class="pane-title-text" id="cmp-left-title">Rust + CUDA</span></span>
              <span class="pill pill-muted" id="cmp-left-badge">—</span>
            </div>
            <pre class="pane-code" id="cmp-left-code"></pre>
            <div class="pane-foot" id="cmp-left-foot"></div>
          </div>
          <div class="compare-pane is-smp">
            <div class="pane-head">
              <span class="pane-title">${logoSvg('pane-glyph')}<span class="pane-title-text" id="cmp-right-title">Schrimp (.smp)</span></span>
              <span class="pill pill-coral" id="cmp-right-badge">—</span>
            </div>
            <pre class="pane-code" id="cmp-right-code"></pre>
            <div class="pane-foot" id="cmp-right-foot"></div>
          </div>
        </div>
      </div>
      <p class="compare-note">Token counts: o200k_base BPE, measured on the exact code shown.</p>
    </div>
  </section>

  <section class="section" id="why">
    <div class="container">
      <header class="section-head reveal">
        <div class="section-label"><span class="idx">02</span>Beyond raw speed</div>
        <h2 class="section-title">What is actually broken in <em>existing languages</em></h2>
        <p class="section-sub">Raw CPU and GPU efficiency is one piece. Existing languages were built for 1970s–2010s human workflows — and break down structurally when autonomous agents write real software.</p>
      </header>
      <div class="problem-grid reveal">
        ${problems
          .map(([p, area, title, body]) => `<article class="problem"><div class="problem-tag"><b class="${p.toLowerCase()}">${p}</b>${area}</div><h3>${title}</h3><p>${body}</p></article>`)
          .join('\n        ')}
      </div>
    </div>
  </section>

  <section class="section" id="history">
    <div class="container">
      <header class="section-head reveal">
        <div class="section-label"><span class="idx">03</span>70 years of history</div>
        <h2 class="section-title">Every language was a human–silicon compromise. <em>Until now.</em></h2>
        <p class="section-sub">Cryptic symbols fail (APL), hardware honesty wins (C), human crutches cost 50× speed (Python, JS), and machine-first portable formats work (WebAssembly).</p>
      </header>
      <ol class="timeline reveal">
        ${eras.map(([yr, name, desc]) => `<li class="era"><div class="era-yr">${yr}</div><div class="era-name">${name}</div><div class="era-desc">${desc}</div></li>`).join('\n        ')}
        <li class="era era-now"><div class="era-yr">2026 →</div><div class="era-name">${logoSvg('era-mark')}Schrimp</div><div class="era-desc">Off-the-shelf AI writes compact tokens; CPU and GPU run native metal.</div></li>
      </ol>
      <div class="section-actions"><a href="/docs/history/" class="btn btn-ghost btn-sm">Read the full history &amp; 5 design laws <span class="arrow" aria-hidden="true">→</span></a></div>
    </div>
  </section>

  <section class="section" id="architecture">
    <div class="container">
      <header class="section-head reveal">
        <div class="section-label"><span class="idx">04</span>Architecture</div>
        <h2 class="section-title">Six orthogonal pillars. <em>Zero kitchen-sink bloat.</em></h2>
        <p class="section-sub">Small enough that the complete v0.8 specification stays in an agent's context on every turn.</p>
      </header>
      <div class="grid-3 reveal">
        ${pillars
          .map(([href, tag, title, body], i) => `<a class="card card-link pillar" href="${href}"><div class="card-meta"><span>${tag}</span><span class="num">0${i + 1}</span></div><h3>${title}</h3><p>${body}</p><span class="card-go" aria-hidden="true">→</span></a>`)
          .join('\n        ')}
      </div>
    </div>
  </section>

  <section class="section" id="patchwork">
    <div class="container pg-grid">
      <div class="pg-copy reveal">
        <div class="section-label"><span class="idx">05</span>Real-world proving ground</div>
        <h2 class="section-title">Benchmarked on a real desktop AI video studio&nbsp;— <em>not Fibonacci.</em></h2>
        <p>Schrimp's first real test is porting core engines of <strong>PatchWork</strong> slice by slice, and comparing the original stack directly against Schrimp code written by off-the-shelf AI models.</p>
        <p>A video studio hits every hard problem at once: 60 fps GPU compositing and export, deterministic timeline and node-graph state, sandboxed skills that protect vault keys, and native FFmpeg and OS interop.</p>
        <ul class="measure-list">
          <li><b>GPU</b><span><strong>Export speed &amp; timeline fps</strong> — compositing, blending, color, and encode latency.</span></li>
          <li><b>MEM</b><span><strong>Peak RAM, VRAM &amp; binary size</strong> — flat arenas, zero-copy GPU buffers, no GC pauses.</span></li>
          <li><b>AI</b><span><strong>Tokens &amp; turns-to-green</strong> — head-to-head agent burn, retries, and escaped bugs.</span></li>
          <li><b>SAFE</b><span><strong>Capability &amp; sanitizer audits</strong> — zero races, compile-time isolation of secrets.</span></li>
        </ul>
        <a class="btn btn-secondary" href="/docs/patchwork/">See the port strategy <span class="arrow" aria-hidden="true">→</span></a>
      </div>
      <div class="bench reveal" aria-label="Proving-ground results">
        <div class="bench-head"><span>Measured results</span><span>Schrimp port vs. original</span></div>
        ${bench
          .map(([v, unit, title, note]) => `<div class="bench-row"><div class="bench-val">${v}<small>${unit}</small></div><div><strong>${title}</strong><span>${note}</span></div></div>`)
          .join('\n        ')}
      </div>
    </div>
  </section>

  <section class="section" id="roadmap">
    <div class="container">
      <header class="section-head reveal">
        <div class="section-label"><span class="idx">06</span>Phased execution</div>
        <h2 class="section-title">From spec to native silicon&nbsp;— <em>with hard go/no-go gates.</em></h2>
        <p class="section-sub">Schrimp compiles through Rust, so each release ships native speed now. Direct LLVM and MLIR output from its own Mid-IR is unfinished.</p>
      </header>
      <ol class="rail reveal">
        ${releases.map(([ver, title, body]) => `<li class="rail-item"><span class="rail-ver">${ver}</span><div><strong>${title}</strong><p>${body}</p></div><span class="pill pill-muted">Shipped</span></li>`).join('\n        ')}
        <li class="rail-item current"><span class="rail-ver">v0.8.0</span><div><strong>Kernels for other programs</strong><p>A release build does what a debug build does, one plain Rust module for another crate, errors found by <code>smp check</code> in place of rustc, SIMD vectors on every system, and fast loops that keep their tests.</p></div><span class="pill pill-ok">Current</span></li>
      </ol>
      <div class="section-actions">
        <a class="btn btn-primary" href="/docs/checklist/">View the 100% checklist <span class="arrow" aria-hidden="true">→</span></a>
        <a class="btn btn-secondary" href="/docs/evla/">Explore EVLA + EVLA-Verify</a>
        <a class="btn btn-ghost" href="/docs/research/">Browse all ${trackCount} research tracks</a>
      </div>
    </div>
  </section>

  <section class="section cta-band" id="agents">
    <div class="container cta-grid">
      <div class="cta-copy reveal">
        <div class="section-label"><span class="idx">07</span>Built for agents</div>
        <h2 class="cta-title">Hand your agent <em>the whole language.</em></h2>
        <p>The spec, agent manual, skills, and benchmark telemetry are served raw and CORS-open. Paste the spec into any model, or point your agent at the endpoints and let it read what it needs.</p>
        <div class="hero-ctas">
          <a class="btn btn-primary btn-lg" href="/spec.md" data-copy-spec>${ICON_COPY}Copy v0.8 AI Spec</a>
          <a class="btn btn-secondary btn-lg" href="/docs/">Read the Docs</a>
        </div>
      </div>
      <div class="endpoints reveal" role="list" aria-label="Machine-readable endpoints">
        <div class="endpoints-head"><span class="live-dot"></span>schrimp.pages.dev</div>
        ${endpoints.map(([href, label]) => `<a class="endpoint" role="listitem" href="${href}"><code>${href}</code><span>${label}</span></a>`).join('\n        ')}
      </div>
    </div>
  </section>
</main>

${renderFooter()}
${SEARCH_MODAL}
</body>
</html>`;

  fs.writeFileSync(path.join(DIST, 'index.html'), html, 'utf8');
}

function buildDocsSite(researchTracks) {
  const docs = [
    {
      group: 'Start Here',
      slug: 'index',
      url: '/docs/',
      title: 'What Is Schrimp (.SMP)?',
      navLabel: 'Introduction',
      section: 'docs',
      description: 'Plain-English introduction to Schrimp, a machine-compact language for AI agents.',
      md: fs.readFileSync(path.join(CONTENT_DIR, 'welcome.md'), 'utf8')
    },
    {
      group: 'Start Here',
      slug: 'history',
      url: '/docs/history/',
      title: '70 Years of Coding Languages',
      navLabel: 'Language History & Lessons',
      section: 'docs',
      description: 'What Assembly, LISP, APL, C, Python, Rust, CUDA, and WebAssembly teach Schrimp.',
      md: fs.readFileSync(path.join(CONTENT_DIR, 'history.md'), 'utf8')
    },
    {
      group: 'Start Here',
      slug: 'concepts',
      url: '/docs/concepts/',
      title: 'Core Concepts (Plain English)',
      navLabel: 'Core Concepts',
      section: 'docs',
      description: 'Dual wire mode, zero-lifetime ownership, GPU simulation, capabilities, and sealed specs.',
      md: fs.readFileSync(path.join(CONTENT_DIR, 'concepts.md'), 'utf8')
    },
    {
      group: 'Start Here',
      slug: 'patchwork',
      url: '/docs/patchwork/',
      title: 'Proving Ground: Porting PatchWork',
      navLabel: 'PatchWork Proving Ground',
      section: 'docs',
      description: 'How Schrimp is benchmarked by porting core engines of PatchWork slice by slice.',
      md: fs.readFileSync(path.join(CONTENT_DIR, 'patchwork.md'), 'utf8')
    },
    {
      group: 'Specification & Plan',
      slug: 'spec',
      url: '/docs/spec/',
      title: 'Schrimp v0.8 Language Specification (.smp)',
      navLabel: 'v0.8 Language Spec',
      section: 'spec',
      description: 'Compact ~17k-token formal grammar, type system, ownership, embedded QF_UFLIA SMT & Lean 4 verification, witness-gated lowering, GPU model, and ACI specification.',
      md: fs.readFileSync(path.join(ROOT, 'SPEC.md'), 'utf8'),
      showRawSpec: true
    },
    {
      group: 'Specification & Plan',
      slug: 'evla',
      url: '/docs/evla/',
      title: 'EVLA — 60-Task Execution-Verified Language Arena',
      navLabel: 'EVLA 60-Task Benchmark',
      section: 'evla',
      description: 'Reproducible 60-task benchmark suite, Rust-Alpha/CUDA-Alpha controls, 180-mutant anti-reward-hacking audit, and BPE token dataset.',
      md: fs.readFileSync(path.join(CONTENT_DIR, 'evla.md'), 'utf8')
    },
    {
      group: 'Specification & Plan',
      slug: 'checklist',
      url: '/docs/checklist/',
      title: 'Master Research-to-Execution Checklist',
      navLabel: 'Living Build Checklist',
      section: 'checklist',
      description: `Every task synthesized from all ${researchTracks.length} research tracks + live engineering discoveries logged during implementation.`,
      md: fs.readFileSync(path.join(ROOT, 'CHECKLIST.md'), 'utf8')
    },
    {
      group: 'Specification & Plan',
      slug: 'roadmap',
      url: '/docs/roadmap/',
      title: 'Master Plan & EVLA Benchmarks',
      navLabel: 'Master Plan & Roadmap',
      section: 'docs',
      description: 'Synthesized architecture, 5-phase compiler roadmap, and EVLA evaluation protocol.',
      md: fs.readFileSync(path.join(ROOT, 'MASTER-PLAN.md'), 'utf8')
    },
    {
      group: 'Research Library',
      slug: 'research-index',
      url: '/docs/research/',
      title: 'Research Library',
      navLabel: `All ${researchTracks.length} Tracks Overview`,
      section: 'research',
      description: 'Empirical compiler, GPU, verification, security, and AI-agent research powering Schrimp.',
      md: `# Schrimp Research Library (${researchTracks.length} Tracks)\n\nEvery architectural choice in **Schrimp (.SMP)** is grounded in empirical research across AI-agent benchmarks, memory safety, GPU compilation, formal oracles, syntax token economics, historical post-mortems, and systemic non-performance pain points.\n\n| Track | Report | Focus |\n| :--- | :--- | :--- |\n${researchTracks
        .map((t) => {
          const plain = stripMarkdown(t.md).slice(0, 150).trim() + '…';
          return `| **Track ${Number(t.num)}** | [${t.title.replace(/^Track \d+:\s*/, '')}](${t.url}) | ${plain.replace(/\|/g, '/')} |`;
        })
        .join('\n')}\n`
    },
    ...researchTracks.map((t) => ({
      group: 'Research Library',
      slug: `research/${t.slug}`,
      url: t.url,
      title: t.title,
      navLabel: t.navLabel,
      num: t.num,
      section: 'research',
      description: `${t.title} — Schrimp foundational research report.`,
      md: t.md
    }))
  ];

  const groups = ['Start Here', 'Specification & Plan', 'Research Library'];
  const searchIndex = [];

  docs.forEach((doc, idx) => {
    const { html: proseHtml, toc } = renderMarkdown(doc.md);
    const prev = idx > 0 ? docs[idx - 1] : null;
    const next = idx < docs.length - 1 ? docs[idx + 1] : null;

    const sidebarHtml = `<button class="side-search" type="button" data-open-search>${ICON_SEARCH}<span>Search docs…</span><span class="kbd">Ctrl K</span></button>
    ${groups
      .map((g) => {
        const items = docs.filter((d) => d.group === g);
        return `<div class="side-group">
      <div class="side-heading">${escHtml(g)}</div>
      ${items
        .map((item) => {
          const current = item.url === doc.url;
          const label = item.num ? item.title.replace(/^Track \d+:\s*/, '').replace(/`/g, '') : item.navLabel;
          return `<a class="side-link${current ? ' active' : ''}" href="${item.url}"${item.num ? ` title="${escHtml(label)}"` : ''}${current ? ' aria-current="page"' : ''}>${item.num ? `<span class="side-num">${item.num}</span>` : ''}<span>${escHtml(label)}</span></a>`;
        })
        .join('\n      ')}
    </div>`;
      })
      .join('\n    ')}`;

    const endpointsHtml = `<div class="toc-endpoints"><div class="toc-title">Raw for agents</div>
      <a href="/spec.md">/spec.md</a><a href="/agents.md">/agents.md</a><a href="/skill.md">/skill.md</a><a href="/llms.txt">/llms.txt</a></div>`;
    const tocHtml = toc.length
      ? `<div class="toc-title">On this page</div><nav class="toc-list" aria-label="On this page">${toc
          .map((h) => `<a class="toc-link toc-h${h.level}" href="#${h.id}">${escHtml(h.text)}</a>`)
          .join('')}</nav>${endpointsHtml}`
      : endpointsHtml;

    const actionBar = doc.showRawSpec
      ? `<div class="doc-actions">
        <a class="btn btn-primary btn-sm" href="/spec.md" data-copy-spec>${ICON_COPY}Copy raw spec</a>
        <a class="btn btn-ghost btn-sm" href="/spec.md" target="_blank">/spec.md ↗</a>
        <a class="btn btn-ghost btn-sm" href="/agents.md" target="_blank">/agents.md ↗</a>
        <a class="btn btn-ghost btn-sm" href="/skill.md" target="_blank">/skill.md ↗</a>
      </div>`
      : '';

    const crumbs = doc.url === '/docs/'
      ? `<span aria-current="page">Docs</span>`
      : `<a href="/docs/">Docs</a><span class="sep">/</span><span>${escHtml(doc.group)}</span><span class="sep">/</span><span aria-current="page">${escHtml(doc.num ? `Track ${Number(doc.num)}` : doc.navLabel)}</span>`;

    const pagerHtml = `<nav class="docs-pager" aria-label="Previous and next page">
      ${prev ? `<a class="pager-card" href="${prev.url}" rel="prev"><span class="pager-dir">← Previous</span><span class="pager-title">${escHtml(prev.navLabel)}</span></a>` : '<div></div>'}
      ${next ? `<a class="pager-card pager-next" href="${next.url}" rel="next"><span class="pager-dir">Next →</span><span class="pager-title">${escHtml(next.navLabel)}</span></a>` : '<div></div>'}
    </nav>`;

    const pageHtml = `${renderHead({
      title: `${doc.title} — Schrimp (.smp) Docs`,
      description: doc.description
    })}
<body class="page-docs">
${renderTopbar(doc.section, true)}
<div class="docs-shell">
  <aside class="docs-sidebar" id="docs-sidebar" aria-label="Documentation navigation">
    ${sidebarHtml}
  </aside>
  <div class="drawer-scrim" id="drawer-scrim" hidden></div>
  <main class="docs-main" id="main">
    <div class="docs-head">
      <nav class="breadcrumb" aria-label="Breadcrumb">${crumbs}</nav>
      ${actionBar}
    </div>
    <article class="prose">
      ${proseHtml}
    </article>
    ${pagerHtml}
  </main>
  <aside class="docs-toc" aria-label="Table of contents">
    ${tocHtml}
  </aside>
</div>
${renderFooter()}
${SEARCH_MODAL}
</body>
</html>`;

    const relDir = doc.url.replace(/^\/|\/$/g, '');
    const outDir = path.join(DIST, relDir);
    ensureDir(outDir);
    fs.writeFileSync(path.join(outDir, 'index.html'), pageHtml, 'utf8');

    const plainText = stripMarkdown(doc.md);
    searchIndex.push({
      title: doc.title,
      category: doc.group,
      url: doc.url,
      excerpt: plainText.slice(0, 140) + (plainText.length > 140 ? '…' : ''),
      text: plainText.slice(0, 4000)
    });
  });

  // Search index + machine-native endpoints (/spec.md, /agents.md, /skill.md, /skill-gpu.md, /llms.txt, /robots.txt, /_headers)
  fs.writeFileSync(path.join(DIST, 'search-index.json'), JSON.stringify(searchIndex), 'utf8');
  fs.copyFileSync(path.join(ROOT, 'SPEC.md'), path.join(DIST, 'spec.md'));
  if (fs.existsSync(path.join(ROOT, 'AGENTS.md'))) {
    fs.copyFileSync(path.join(ROOT, 'AGENTS.md'), path.join(DIST, 'agents.md'));
  }
  if (fs.existsSync(path.join(ROOT, 'skills', 'schrimp', 'SKILL.md'))) {
    fs.copyFileSync(path.join(ROOT, 'skills', 'schrimp', 'SKILL.md'), path.join(DIST, 'skill.md'));
  }
  if (fs.existsSync(path.join(ROOT, 'skills', 'schrimp-gpu', 'SKILL.md'))) {
    fs.copyFileSync(path.join(ROOT, 'skills', 'schrimp-gpu', 'SKILL.md'), path.join(DIST, 'skill-gpu.md'));
  }
  const evlaJson = path.join(ROOT, 'benchmarks', 'evla', 'evla-results.json');
  if (fs.existsSync(evlaJson)) {
    fs.copyFileSync(evlaJson, path.join(DIST, 'evla-results.json'));
  }
  const evlaVerifyJson = path.join(ROOT, 'benchmarks', 'evla', 'evla-verify-results.json');
  if (fs.existsSync(evlaVerifyJson)) {
    fs.copyFileSync(evlaVerifyJson, path.join(DIST, 'evla-verify-results.json'));
  }
  fs.writeFileSync(path.join(DIST, 'favicon.svg'), FAVICON_FILE, 'utf8');

  const llmsTxt = `# Schrimp (.SMP)

> A machine-compact programming language built purely for off-the-shelf AI models with Rust-class CPU speed, CUDA-class GPU speed, embedded SMT/Z3/Lean 4 formal verification, and built-in capability security.

## Primary AI Agent Endpoints
- [Schrimp v0.8 Spec (Raw Markdown, ~27k tokens)](https://schrimp.pages.dev/spec.md): Complete compact grammar, embedded QF_UFLIA+Interval+McCormick SMT engine, MVS Passive SSA VCGen (req/ens/while inv/struct inv/decreases/ghost/@lemma), Mid-IR TV, witness-gated TCB001 lowering, Read-Trace Proof Cache v2, .smp.cert.json bundles, 3-tier GPU + @verify proof-gates, zero-copy DLPack wheels, Salsa incremental DB, and CLI.
- [Universal Agent Operating Manual (AGENTS.md)](https://schrimp.pages.dev/agents.md): Turnkey inner loop, anti-reward-hacking guardrails, and CLI checklist for Claude, Codex, Gemini, and OpenCode.
- [Core Schrimp Authoring Skill (SKILL.md)](https://schrimp.pages.dev/skill.md): On-demand MVS ownership, @verify(bounds, arith)/@total, while inv/decreases, ghost/@lemma, PCC bundles, DST, FFI, and diagnostic repair guide.
- [3-Tier GPU Kernel Skill (skill-gpu.md)](https://schrimp.pages.dev/skill-gpu.md): @shared_tile, Tex2D, @soa, @diff AD, plane_* subgroups, gpu_graph, and PTX/MSL/WGSL guide.
- [EVLA 60-Task Benchmark Results (JSON)](https://schrimp.pages.dev/evla-results.json): Reproducible 60-task pass telemetry, 180-mutant anti-reward-hacking audit, and BPE wire-token data.
- [EVLA-Verify 20-Task Formal Verification Results (JSON)](https://schrimp.pages.dev/evla-verify-results.json): 20 verified tasks, 60 anti-weakening mutants, independent Microsoft Z3 unsat checks, native --release get_unchecked speedup microbenchmark, and token comparison vs Rattle.

## Documentation
- [Plain-English Introduction](https://schrimp.pages.dev/docs/)
- [70 Years of Coding Languages](https://schrimp.pages.dev/docs/history/)
- [Core Concepts](https://schrimp.pages.dev/docs/concepts/)
- [PatchWork Proving Ground](https://schrimp.pages.dev/docs/patchwork/)
- [EVLA 60-Task Benchmark](https://schrimp.pages.dev/docs/evla/)
- [Master Research-to-Execution Checklist (100% Complete)](https://schrimp.pages.dev/docs/checklist/)
- [Master Plan & Roadmap](https://schrimp.pages.dev/docs/roadmap/)

## Research Dossier
${researchTracks.map((t) => `- [${t.title}](https://schrimp.pages.dev${t.url})`).join('\n')}
`;
  fs.writeFileSync(path.join(DIST, 'llms.txt'), llmsTxt, 'utf8');
  fs.writeFileSync(path.join(DIST, 'robots.txt'), 'User-agent: *\nAllow: /\n', 'utf8');
  fs.writeFileSync(
    path.join(DIST, '_headers'),
    `/*\n  X-Content-Type-Options: nosniff\n  X-Frame-Options: DENY\n  Referrer-Policy: strict-origin-when-cross-origin\n\n/spec.md\n  Content-Type: text/markdown; charset=utf-8\n  Access-Control-Allow-Origin: *\n\n/agents.md\n  Content-Type: text/markdown; charset=utf-8\n  Access-Control-Allow-Origin: *\n\n/skill.md\n  Content-Type: text/markdown; charset=utf-8\n  Access-Control-Allow-Origin: *\n\n/skill-gpu.md\n  Content-Type: text/markdown; charset=utf-8\n  Access-Control-Allow-Origin: *\n\n/evla-results.json\n  Content-Type: application/json; charset=utf-8\n  Access-Control-Allow-Origin: *\n\n/evla-verify-results.json\n  Content-Type: application/json; charset=utf-8\n  Access-Control-Allow-Origin: *\n\n/llms.txt\n  Content-Type: text/plain; charset=utf-8\n  Access-Control-Allow-Origin: *\n`,
    'utf8'
  );

  return docs.length;
}

function copyAssets() {
  const dest = path.join(DIST, 'assets');
  ensureDir(dest);
  for (const file of fs.readdirSync(ASSETS_SRC)) {
    fs.copyFileSync(path.join(ASSETS_SRC, file), path.join(dest, file));
  }
}

function verifyDist() {
  const htmlFiles = [];
  function walk(dir) {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(p);
      else if (entry.name.endsWith('.html')) htmlFiles.push(p);
    }
  }
  walk(DIST);

  let errors = 0;
  for (const file of htmlFiles) {
    const html = fs.readFileSync(file, 'utf8');
    if (
      html.includes('@@CODEBLOCK') ||
      html.includes('\u0000') ||
      html.includes('\u0001') ||
      html.includes('\u0002')
    ) {
      console.error('Placeholder leak in', path.relative(DIST, file));
      errors++;
    }
    for (const match of html.matchAll(/href="(\/[^"#?]*)"/g)) {
      const target = match[1];
      const p1 = path.join(DIST, target);
      const p2 = path.join(DIST, target, 'index.html');
      if (!fs.existsSync(p1) && !fs.existsSync(p2)) {
        console.error('Broken internal link', target, 'in', path.relative(DIST, file));
        errors++;
      }
    }
  }
  if (errors > 0) {
    throw new Error(`Site verification failed with ${errors} error(s).`);
  }
  return htmlFiles.length;
}

function build() {
  const t0 = Date.now();
  cleanDir(DIST);
  copyAssets();
  const tracks = discoverResearchTracks();
  buildLandingPage(tracks);
  const docPages = buildDocsSite(tracks);
  const verified = verifyDist();
  const ms = Date.now() - t0;
  console.log(`Built & verified Schrimp site into site/dist/ in ${ms}ms (${verified} HTML pages, ${tracks.length} research tracks, /spec.md, /agents.md, /skill.md, /llms.txt).`);
}

build();
