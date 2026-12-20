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
    const html = `<pre><code class="lang-${escHtml(lang || 'text')}">${highlightCode(body.replace(/\n$/, ''), lang)}</code></pre>`;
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
      out.push(`<h${level} id="${id}">${rendered}</h${level}>`);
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

const LOGO_SVG = `<svg width="28" height="28" viewBox="0 0 32 32" fill="none" aria-hidden="true">
  <rect x="1.5" y="1.5" width="29" height="29" rx="8" fill="#11151E" stroke="#FF6B4A" stroke-width="1.8"/>
  <!-- Sweeping shrimp antennae -->
  <path d="M12.5 9.5C9.5 6.5 6.5 7 5.5 9.2" stroke="#22D3EE" stroke-width="1.4" stroke-linecap="round"/>
  <path d="M14.2 8.6C12.5 5.4 9.2 4.8 7 6.2" stroke="#F59E0B" stroke-width="1.3" stroke-linecap="round"/>
  <!-- Curled segmented shrimp body -->
  <path d="M13 10.5C17.8 9.2 22.8 11.4 23.6 15.8C24.3 19.8 21.4 23.4 16.8 24C14.2 24.3 11.8 23.3 10.6 21.8" stroke="#FF6B4A" stroke-width="4.2" stroke-linecap="round"/>
  <!-- Armor shell segment ribs -->
  <path d="M19.8 12.2L17.4 14.4M22.2 16.2L19.1 16.7M20.6 20.5L18.1 19.1" stroke="#11151E" stroke-width="1.4" stroke-linecap="round"/>
  <!-- Head & rostrum -->
  <path d="M14.5 10.3C11.8 10.6 9.8 12.3 9.2 14.3L13.6 14.8C14.8 14.9 15.6 13.8 15.5 12.5Z" fill="#FF7A59"/>
  <!-- Bright cyan eye -->
  <circle cx="12.2" cy="12.1" r="1.25" fill="#22D3EE"/>
  <!-- Fan tail fin -->
  <path d="M10.8 21.8L7.2 21.2L8.4 23.6L6.8 25.5L10.6 24.1Z" fill="#F59E0B"/>
</svg>`;

const FAVICON_SVG = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">
  <rect x="1.5" y="1.5" width="29" height="29" rx="8" fill="#0B0D12" stroke="#FF6B4A" stroke-width="2"/>
  <path d="M12.5 9.5C9.5 6.5 6.5 7 5.5 9.2" fill="none" stroke="#22D3EE" stroke-width="1.5" stroke-linecap="round"/>
  <path d="M14.2 8.6C12.5 5.4 9.2 4.8 7 6.2" fill="none" stroke="#F59E0B" stroke-width="1.4" stroke-linecap="round"/>
  <path d="M13 10.5C17.8 9.2 22.8 11.4 23.6 15.8C24.3 19.8 21.4 23.4 16.8 24C14.2 24.3 11.8 23.3 10.6 21.8" fill="none" stroke="#FF6B4A" stroke-width="4.4" stroke-linecap="round"/>
  <path d="M19.8 12.2L17.4 14.4M22.2 16.2L19.1 16.7M20.6 20.5L18.1 19.1" fill="none" stroke="#0B0D12" stroke-width="1.4" stroke-linecap="round"/>
  <path d="M14.5 10.3C11.8 10.6 9.8 12.3 9.2 14.3L13.6 14.8C14.8 14.9 15.6 13.8 15.5 12.5Z" fill="#FF7A59"/>
  <circle cx="12.2" cy="12.1" r="1.35" fill="#22D3EE"/>
  <path d="M10.8 21.8L7.2 21.2L8.4 23.6L6.8 25.5L10.6 24.1Z" fill="#F59E0B"/>
</svg>`;

function renderHead({ title, description }) {
  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>${escHtml(title)}</title>
  <meta name="description" content="${escHtml(description)}">
  <meta property="og:title" content="${escHtml(title)}">
  <meta property="og:description" content="${escHtml(description)}">
  <meta property="og:type" content="website">
  <link rel="icon" type="image/svg+xml" href="/favicon.svg">
  <link rel="stylesheet" href="/assets/styles.css">
</head>`;
}

function renderTopbar(activeSection, showDocsMobile = false) {
  return `<div class="bg-grid"></div>
<header class="topbar">
  <div class="topbar-inner">
    <div style="display:flex;align-items:center;gap:12px;">
      ${showDocsMobile ? '<button class="mobile-toggle" id="mobile-docs-toggle" type="button">Menu</button>' : ''}
      <a class="brand" href="/">
        ${LOGO_SVG}
        <span>Schrimp</span>
        <span class="brand-ext">.SMP</span>
      </a>
    </div>
    <nav class="nav-links" aria-label="Primary">
      <a href="/docs/" class="${activeSection === 'docs' ? 'active' : ''}">Docs</a>
      <a href="/docs/spec/" class="${activeSection === 'spec' ? 'active' : ''}">v0.3 Spec</a>
      <a href="/docs/checklist/" class="${activeSection === 'checklist' ? 'active' : ''}">Checklist</a>
      <a href="/docs/patchwork/" class="${activeSection === 'patchwork' ? 'active' : ''}">PatchWork</a>
      <a href="/docs/research/" class="${activeSection === 'research' ? 'active' : ''}">Research</a>
      <a href="https://github.com/bchenner/schrimp" target="_blank" rel="noopener noreferrer">GitHub ↗</a>
    </nav>
    <div class="nav-actions">
      <button class="search-trigger" type="button" data-open-search>
        <span>Search</span><span class="kbd">Ctrl K</span>
      </button>
      <a class="btn btn-primary btn-sm" href="/spec.md" data-copy-spec>Copy AI Spec</a>
    </div>
  </div>
</header>`;
}

const SEARCH_MODAL = `<div class="modal-backdrop" id="search-backdrop" role="dialog" aria-modal="true" aria-label="Search docs">
  <div class="search-modal">
    <div class="search-input-wrap">
      <span style="color:var(--amber);font-family:var(--font-mono);font-size:0.85rem;">&gt;_</span>
      <input class="search-input" id="search-input" type="search" placeholder="Search Schrimp docs, v0.2 spec, GPU model, research tracks..." autocomplete="off">
      <span class="kbd">ESC</span>
    </div>
    <div class="search-results" id="search-results"></div>
  </div>
</div>
<script src="/assets/app.js"></script>`;

function renderFooter() {
  return `<footer class="footer">
  <div class="container footer-inner">
    <div>
      <strong style="color:var(--text);font-family:var(--font-display);">Schrimp (.SMP)</strong> — Machine-compact programming language for AI agents. Apache 2.0 License.
    </div>
    <div class="footer-links">
      <a href="/docs/">Docs</a>
      <a href="/docs/spec/">v0.2 Spec</a>
      <a href="/spec.md">Raw /spec.md</a>
      <a href="/llms.txt">/llms.txt</a>
      <a href="/docs/research/">Research Library</a>
      <a href="https://github.com/bchenner/schrimp" target="_blank" rel="noopener noreferrer">GitHub</a>
    </div>
  </div>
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

function buildLandingPage(researchTracks) {
  const trackCount = researchTracks.length;
  const html = `${renderHead({
    title: 'Schrimp (.SMP) — Machine-Compact Programming Language for AI Agents',
    description:
      'Maximum meaning, minimum tokens, Rust-class CPU speed, CUDA-class GPU performance, and built-in capability security—engineered purely for off-the-shelf AI models.'
  })}
<body>
${renderTopbar('home', false)}

<main>
  <!-- HERO -->
  <section class="hero">
    <div class="container">
      <div class="hero-badge"><span class="hero-dot"></span>SCHRIMP v0.7.0 LIVE · EMBEDDED SMT + Z3 &amp; LEAN 4 PROOFS · 3-OS CI · .SMP</div>
      <h1>Maximum meaning. Minimum tokens. <span class="accent">Native CPU &amp; GPU speed.</span></h1>
      <p class="hero-lead">
        <strong>Schrimp</strong> is a programming language engineered purely for <strong>off-the-shelf AI models</strong>—skipping 70 years of human-readability compromises to deliver Rust-class CPU efficiency, CUDA-class GPU speed, formal SMT/Lean 4 proofs, and built-in capability security.
      </p>
      <div class="hero-ctas">
        <a class="btn btn-primary" href="/docs/">Read the Docs →</a>
        <a class="btn btn-secondary" href="/spec.md" data-copy-spec>Copy v0.7 AI Spec (&lt;4k tokens)</a>
        <a class="btn btn-secondary" href="/agents.md">AGENTS.md / Skills</a>
        <a class="btn btn-secondary" href="/docs/evla/">EVLA + EVLA-Verify →</a>
        <a class="btn btn-ghost" href="https://github.com/bchenner/schrimp" target="_blank" rel="noopener noreferrer">View on GitHub ↗</a>
      </div>

      <div class="hero-stats">
        <div class="stat-card">
          <div class="stat-val amber">~40–50%</div>
          <div class="stat-label">Fewer LLM tokens in Compact Wire Mode</div>
        </div>
        <div class="stat-card">
          <div class="stat-val cyan">0 Lifetimes</div>
          <div class="stat-label">Full LLVM noalias &amp; PTX __restrict__ without 'a</div>
        </div>
        <div class="stat-card">
          <div class="stat-val green">3.14 ms</div>
          <div class="stat-label">Measured Salsa incremental check (110k LOC DAG)</div>
        </div>
        <div class="stat-card">
          <div class="stat-val">${trackCount} Tracks</div>
          <div class="stat-label">Empirical research backing every rule</div>
        </div>
      </div>

      <!-- INTERACTIVE COMPARATOR -->
      <div class="compare-shell" id="compare-shell">
        <div class="compare-bar">
          <div class="tab-group" role="tablist">
            <button class="tab-btn active" type="button" data-tab="gpu">GPU Frame Blend</button>
            <button class="tab-btn" type="button" data-tab="cap">Zero-Ambient Security</button>
            <button class="tab-btn" type="button" data-tab="spec">Sealed Verification</button>
          </div>
          <div class="wire-toggle">
            <span>Schrimp format:</span>
            <button class="wire-btn active" type="button" data-mode="wire">Compact Wire (AI)</button>
            <button class="wire-btn" type="button" data-mode="human">Human Audit View</button>
          </div>
        </div>
        <div class="compare-grid">
          <div class="compare-pane">
            <div class="pane-head">
              <span class="pane-title" id="cmp-left-title">Rust + CUDA</span>
              <span class="pill pill-red" id="cmp-left-badge">~168 tokens</span>
            </div>
            <pre class="pane-code" id="cmp-left-code"></pre>
            <div class="pane-foot" id="cmp-left-foot"></div>
          </div>
          <div class="compare-pane">
            <div class="pane-head">
              <span class="pane-title" id="cmp-right-title">Schrimp (.SMP)</span>
              <span class="pill pill-green" id="cmp-right-badge">~82 tokens</span>
            </div>
            <pre class="pane-code" id="cmp-right-code"></pre>
            <div class="pane-foot" id="cmp-right-foot"></div>
          </div>
        </div>
      </div>
    </div>
  </section>

  <!-- WHY Schrimp -->
  <section class="section" id="why">
    <div class="container">
      <div class="section-label">01 / Beyond Raw Speed</div>
      <h2 class="section-title">What's actually broken in existing languages</h2>
      <p class="section-sub">Raw CPU and GPU efficiency is only one piece. Existing languages were built for 1970s–2010s human workflows—and break down structurally when autonomous AI agents write real software.</p>
      <div class="grid-2">
        <div class="card">
          <span class="card-icon">P0 · SECURITY</span>
          <h3>Hidden Ambient Authority</h3>
          <p>In Python, JS, C++, Go, and Rust, any imported dependency or AI-generated helper can silently read <code>~/.ssh</code>, steal API keys, or open sockets. Schrimp ships <strong>zero ambient I/O</strong>—every capability must be explicitly passed and declared.</p>
        </div>
        <div class="card">
          <span class="card-icon">P0 · TRUST</span>
          <h3>The "Compiles Cleanly" Illusion</h3>
          <p>When humans don't read code, passing unit tests isn't enough: agents routinely trigger silent C++ memory bugs, GPU data races, FP8 precision drift, or weaken tests to pass CI. Schrimp locks human intent in <strong>sealed specs</strong> backed by automated oracles.</p>
        </div>
        <div class="card">
          <span class="card-icon">P1 · AGENT FRICTION</span>
          <h3>Rust's Lifetime Wall &amp; The Clone Tax</h3>
          <p>Rust gives great diagnostics, yet non-local lifetimes (<code>'a</code>, <code>Pin</code>, async <code>Send</code>) push AI agents into retry spirals—and agents silently spam <code>.clone()</code> or <code>unsafe</code> to escape. Schrimp keeps full native speed with local Mutable Value Semantics.</p>
        </div>
        <div class="card">
          <span class="card-icon">P1 · FRAGMENTATION</span>
          <h3>Two-Language, GPU &amp; Build Hell</h3>
          <p>Modern apps stitch together Python + C++ + CUDA + TypeScript + CMake/pip. Every seam leaks context and bugs. Schrimp unifies host logic, GPU kernels, deterministic CPU simulation, and C/PyTorch/Rust interop in one hermetic tool.</p>
        </div>
      </div>
    </div>
  </section>

  <!-- 70-YEAR HISTORY -->
  <section class="section" id="history">
    <div class="container">
      <div class="section-label">02 / 70 Years of History</div>
      <h2 class="section-title">Every language was a human–silicon compromise. Until now.</h2>
      <p class="section-sub">History shows why ultra-cryptic symbols fail (APL), why hardware honesty wins (C), why human crutches cost 50× speed (Python/JS), and why machine-first portable formats work (WebAssembly).</p>
      <div class="timeline">
        <div class="era"><div class="era-yr">1950s</div><div class="era-name">Assembly</div><div class="era-desc">100% machine compact, zero portability, one typo crashes all.</div></div>
        <div class="era"><div class="era-yr">1958</div><div class="era-name">LISP</div><div class="era-desc">Code as clean trees—still the gold standard for machine ASTs.</div></div>
        <div class="era"><div class="era-yr">1962</div><div class="era-name">APL</div><div class="era-desc">1-line glyphs proved cryptic compactness breaks editing.</div></div>
        <div class="era"><div class="era-yr">1972</div><div class="era-name">C</div><div class="era-desc">Hardware honesty won the world; missing safety caused ~70% of CVEs.</div></div>
        <div class="era"><div class="era-yr">1990s</div><div class="era-name">Py / JS / Java</div><div class="era-desc">Traded 10–50× speed to spare human brains; ecosystem beat design.</div></div>
        <div class="era"><div class="era-yr">2015–17</div><div class="era-name">Rust / CUDA / Wasm</div><div class="era-desc">GC-free safety, GPU moats, and portable sandboxed machine bytecode.</div></div>
        <div class="era era-now"><div class="era-yr">2026+</div><div class="era-name">Schrimp (.SMP)</div><div class="era-desc">Off-the-shelf AI writes compact tokens; CPU &amp; GPU run native metal.</div></div>
      </div>
      <div style="margin-top:22px;"><a href="/docs/history/" class="btn btn-ghost btn-sm">Read the full history &amp; 5 design laws →</a></div>
    </div>
  </section>

  <!-- 6 PILLARS -->
  <section class="section" id="architecture">
    <div class="container">
      <div class="section-label">03 / Architecture</div>
      <h2 class="section-title">Six orthogonal primitives. Zero kitchen-sink bloat.</h2>
      <p class="section-sub">Designed so the complete v0.7 specification fits in under 4,000 tokens—small enough for any AI model to hold in full context on every turn.</p>
      <div class="grid-3">
        <a class="card card-link" href="/docs/spec/">
          <span class="card-icon">SYNTAX</span>
          <h3>Token-Optimal LL(1) + Wire Mode</h3>
          <p>32 familiar 1-token keywords, explicit <code>{}</code> braces for clean diffs, and lossless Compact Wire Mode saving ~25–50% LLM tokens.</p>
        </a>
        <a class="card card-link" href="/docs/research/02-memory-ownership-and-concurrency/">
          <span class="card-icon">MEMORY</span>
          <h3>Zero-Lifetime Ownership</h3>
          <p>Mutable Value Semantics (<code>read</code>/<code>mut</code>/<code>move</code>/<code>out</code>), scoped arenas for cyclic graphs, and linear handles—full <code>noalias</code> speed with zero <code>'a</code> or <code>Pin</code>.</p>
        </a>
        <a class="card card-link" href="/docs/research/03-gpu-programming-and-compilation/">
          <span class="card-icon">GPU</span>
          <h3>3-Tier Unified GPU + CPU Sim</h3>
          <p>Safe algebraic tiles by default, warp/plane collectives, quarantined <code>unsafe gpu</code>, O(N) barrier/race proofs, and deterministic CPU simulation.</p>
        </a>
        <a class="card card-link" href="/docs/research/08-structural-problems-of-existing-languages/">
          <span class="card-icon">CAPABILITIES</span>
          <h3>Zero-Ambient Security &amp; DST</h3>
          <p>Pass <code>cap io</code>, <code>fs</code>, <code>net</code>, <code>gpu</code> explicitly—killing supply-chain leaks, async coloring, and flaky bugs via single-seed deterministic replay.</p>
        </a>
        <a class="card card-link" href="/docs/research/05-verification-and-oracles/">
          <span class="card-icon">ORACLES</span>
          <h3>Sealed Specs &amp; 4-Tier Checks</h3>
          <p>Pure <code>req</code>/<code>ens</code> contracts, shrinking adversarial fuzzing, CPU-vs-GPU differential ULP/SQNR checks, and opt-in push-button formal audits.</p>
        </a>
        <a class="card card-link" href="/docs/research/04-compiler-architecture-and-tooling/">
          <span class="card-icon">ACI + INTEROP</span>
          <h3>Sub-50ms Oracle CLI &amp; Native FFI</h3>
          <p>Structured NDJSON errors with zero-token auto-fixes, layout/GPU register queries, built-in C headers, and single-command PyTorch/Rust bindings.</p>
        </a>
      </div>
    </div>
  </section>

  <!-- PATCHWORK PROVING GROUND -->
  <section class="section" id="patchwork">
    <div class="container">
      <div class="section-label">04 / Real-World Proving Ground</div>
      <div class="feature-split">
        <div class="card" style="display:flex;flex-direction:column;justify-content:space-between;">
          <div>
            <h2 class="section-title" style="font-size:1.85rem;">Benchmarked on a real desktop AI video studio—not Fibonacci.</h2>
            <p style="color:var(--text-muted);margin-bottom:18px;">
              Schrimp's first real test is forking and porting core engines of <strong>PatchWork</strong> slice-by-slice—comparing the original stack directly against Schrimp code written by off-the-shelf AI models.
            </p>
            <p style="color:var(--text-muted);margin-bottom:24px;">
              A video studio hits every hard problem at once: 60fps GPU frame compositing and export rendering, deterministic timeline/node-graph state, sandboxed skills protecting Vault keys, and native FFmpeg/OS interop.
            </p>
          </div>
          <div>
            <a class="btn btn-secondary" href="/docs/patchwork/">See the PatchWork Port Strategy →</a>
          </div>
        </div>
        <div class="metric-list">
          <div class="metric-row">
            <div><strong>Export Speed &amp; Timeline FPS</strong><span>Real GPU compositing, blending, color, and encoding latency vs. original PatchWork.</span></div>
            <span class="pill pill-amber">GPU</span>
          </div>
          <div class="metric-row">
            <div><strong>Peak RAM, VRAM &amp; Binary Size</strong><span>Flat arena layouts and zero-copy GPU buffers with zero GC pauses.</span></div>
            <span class="pill pill-cyan">MEM</span>
          </div>
          <div class="metric-row">
            <div><strong>AI Tokens &amp; Turns-to-Green</strong><span>Head-to-head off-the-shelf AI token burn, retry counts, and escaped bugs vs. Rust/CUDA.</span></div>
            <span class="pill pill-green">AI</span>
          </div>
          <div class="metric-row">
            <div><strong>Capability &amp; Sanitizer Audits</strong><span>Zero memory/GPU race errors and compile-time isolation around Vault keys &amp; spend gates.</span></div>
            <span class="pill pill-amber">SAFE</span>
          </div>
        </div>
      </div>
    </div>
  </section>

  <!-- ROADMAP -->
  <section class="section" id="roadmap">
    <div class="container">
      <div class="section-label">05 / Phased Execution</div>
      <h2 class="section-title">From spec to native silicon—with hard go/no-go gates</h2>
      <p class="section-sub">Insulate the frontend behind our own Typed Mid-IR so v1 ships fast with real native speed, then graduates cleanly to Cranelift, LLVM, and MLIR.</p>
      <div class="phase-row">
        <div class="phase-tag">PHASE 0 · DONE</div>
        <div><strong>Spec, ${trackCount}-Track Research &amp; Baseline Audit</strong><div style="font-size:0.86rem;color:var(--text-muted);">Compact <code>.smp</code> spec, ${trackCount}-track research dossier, desktop studio audit, and EVLA 60-task benchmark harness.</div></div>
        <span class="pill pill-green">Complete</span>
      </div>
      <div class="phase-row current">
        <div class="phase-tag">PHASE 1–5 · LIVE</div>
        <div><strong>v0.7.0 Formal SMT/Z3/Lean 4 Verification, Witnessed Lowering, 3-Tier GPU &amp; 4K120 Stage 2 Shell</strong><div style="font-size:0.86rem;color:var(--text-muted);">Pure-Rust zero-dep QF_UFLIA+Interval+McCormick SMT engine + MVS Passive SSA VCGen (<code>req</code>/<code>ens</code>/<code>while inv</code>/<code>struct inv</code>/<code>decreases</code>/<code>ghost</code>/<code>@lemma</code>), Alive2-style Mid-IR TV (<code>TV001</code>), witness-gated <code>TCB001</code> lowering + <code>.smp.cert.json</code> bundles audited by real Z3 &amp; zero-Mathlib Lean 4 in 4-job 3-OS CI, Read-Trace Proof Cache v2, 3-tier GPU (WGSL/PTX/AMDGPU/MSL/Metal 4), EVLA 60/60 + EVLA-Verify 20/20, and 4.88 MB 4K120 Stage 2 native GPU shell.</div></div>
        <span class="pill pill-green">v0.7.0 Shipped</span>
      </div>
      <div style="margin-top:24px;display:flex;flex-wrap:wrap;gap:12px;">
        <a class="btn btn-primary" href="/docs/checklist/">View 100% Completed Checklist →</a>
        <a class="btn btn-secondary" href="/docs/evla/">Explore EVLA 60-Task Benchmark</a>
        <a class="btn btn-secondary" href="/docs/research/">Browse All ${trackCount} Research Tracks</a>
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
      section: 'patchwork',
      description: 'How Schrimp is benchmarked by porting core engines of PatchWork slice by slice.',
      md: fs.readFileSync(path.join(CONTENT_DIR, 'patchwork.md'), 'utf8')
    },
    {
      group: 'Specification & Plan',
      slug: 'spec',
      url: '/docs/spec/',
      title: 'Schrimp v0.7 Language Specification (.smp)',
      navLabel: 'v0.7 Language Spec',
      section: 'spec',
      description: 'Compact <4k-token formal grammar, type system, ownership, embedded QF_UFLIA SMT & Lean 4 verification, witness-gated lowering, GPU model, and ACI specification.',
      md: fs.readFileSync(path.join(ROOT, 'SPEC.md'), 'utf8'),
      showRawSpec: true
    },
    {
      group: 'Specification & Plan',
      slug: 'evla',
      url: '/docs/evla/',
      title: 'EVLA — 60-Task Execution-Verified Language Arena',
      navLabel: 'EVLA 60-Task Benchmark',
      section: 'docs',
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

    const sidebarHtml = groups
      .map((g) => {
        const items = docs.filter((d) => d.group === g);
        return `<div class="side-group">
          <div class="side-heading">${escHtml(g)}</div>
          ${items
            .map(
              (item) =>
                `<a class="side-link ${item.url === doc.url ? 'active' : ''}" href="${item.url}">${escHtml(item.navLabel)}</a>`
            )
            .join('')}
        </div>`;
      })
      .join('');

    const tocHtml = toc.length
      ? `<div class="toc-title">On This Page</div>${toc
          .map((h) => `<a class="toc-link toc-h${h.level}" href="#${h.id}">${escHtml(h.text)}</a>`)
          .join('')}`
      : `<div class="toc-title">AI Endpoints</div>
         <a class="toc-link" href="/spec.md">Raw /spec.md</a>
         <a class="toc-link" href="/agents.md">Raw /agents.md</a>
         <a class="toc-link" href="/skill.md">Raw /skill.md</a>
         <a class="toc-link" href="/llms.txt">Raw /llms.txt</a>`;

    const actionBar = doc.showRawSpec
      ? `<div style="display:flex;gap:8px;flex-wrap:wrap;">
           <a class="btn btn-primary btn-sm" href="/spec.md" data-copy-spec>Copy Raw Spec</a>
           <a class="btn btn-ghost btn-sm" href="/spec.md" target="_blank">Open /spec.md ↗</a>
           <a class="btn btn-ghost btn-sm" href="/agents.md" target="_blank">/agents.md ↗</a>
           <a class="btn btn-ghost btn-sm" href="/skill.md" target="_blank">/skill.md ↗</a>
         </div>`
      : '';

    const pagerHtml = `<div class="docs-pager">
      ${prev ? `<a class="pager-card" href="${prev.url}"><span class="pager-dir">← Previous</span><span class="pager-title">${escHtml(prev.navLabel)}</span></a>` : '<div></div>'}
      ${next ? `<a class="pager-card pager-next" href="${next.url}"><span class="pager-dir">Next →</span><span class="pager-title">${escHtml(next.navLabel)}</span></a>` : '<div></div>'}
    </div>`;

    const pageHtml = `${renderHead({
      title: `${doc.title} — Schrimp (.SMP) Docs`,
      description: doc.description
    })}
<body>
${renderTopbar(doc.section, true)}
<div class="docs-shell">
  <aside class="docs-sidebar" id="docs-sidebar" aria-label="Documentation Navigation">
    ${sidebarHtml}
  </aside>
  <main class="docs-main">
    <div class="docs-breadcrumb">
      <span>DOCS / ${escHtml(doc.group.toUpperCase())}</span>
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
  fs.writeFileSync(path.join(DIST, 'favicon.svg'), FAVICON_SVG, 'utf8');

  const llmsTxt = `# Schrimp (.SMP)

> A machine-compact programming language built purely for off-the-shelf AI models with Rust-class CPU speed, CUDA-class GPU speed, embedded SMT/Z3/Lean 4 formal verification, and built-in capability security.

## Primary AI Agent Endpoints
- [Schrimp v0.7 Spec (Raw Markdown, <4k tokens)](https://schrimp.pages.dev/spec.md): Complete compact grammar, embedded QF_UFLIA+Interval+McCormick SMT engine, MVS Passive SSA VCGen (req/ens/while inv/struct inv/decreases/ghost/@lemma), Mid-IR TV, witness-gated TCB001 lowering, Read-Trace Proof Cache v2, .smp.cert.json bundles, 3-tier GPU + @verify proof-gates, zero-copy DLPack wheels, Salsa incremental DB, and CLI.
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
