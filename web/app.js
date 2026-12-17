/*
 * RUSTA Editorial Report Client Script
 * Fetches /api/dashboard (and supports live CSV uploads via POST /api/analyze).
 */

let PAYLOAD = null;
let selectedColIdx = 0;
let warningSeverityFilter = "all";
let schemaTypeFilter = "all";
let schemaSort = { key: "index", dir: 1 };

/* ---------------- Formatting Utilities ---------------- */

function escapeHtml(value) {
  return String(value)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function fmtInt(n) {
  return Number(n || 0).toLocaleString("en-US");
}

function fmtFloat(n) {
  if (typeof n !== "number" || !isFinite(n)) return String(n);
  return Number(n.toFixed(4)).toString();
}

function notify(message, isError = false) {
  const el = document.getElementById("statusNotice");
  el.textContent = message;
  el.className = isError ? "status-notice error" : "status-notice";
  el.style.display = "block";
  clearTimeout(el._timer);
  el._timer = setTimeout(() => {
    el.style.display = "none";
  }, 3400);
}

/* ---------------- Navigation ---------------- */

function switchTab(tabName) {
  document.querySelectorAll(".nav-tab").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.tab === tabName);
  });
  document.querySelectorAll(".tab-panel").forEach((panel) => {
    panel.classList.toggle("active", panel.id === `tab-${tabName}`);
  });
}

function inspectColumn(idx) {
  selectedColIdx = idx;
  switchTab("columns");
  renderColumnInspector();
}

/* ---------------- Data Loading ---------------- */

async function loadInitialDashboard() {
  try {
    const resp = await fetch("/api/dashboard");
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    PAYLOAD = await resp.json();
    renderAll();
  } catch (err) {
    document.getElementById("docTitle").textContent = "Failed to load report";
    document.getElementById("docMeta").textContent = err.message;
  }
}

async function uploadCsvFile(file) {
  if (!file) return;
  try {
    notify(`Profiling ${file.name}…`);
    const csvText = await file.text();
    const resp = await fetch("/api/analyze", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ filename: file.name, csv: csvText })
    });
    const data = await resp.json();
    if (!resp.ok) {
      notify(data.error || "Failed to analyze CSV", true);
      return;
    }
    PAYLOAD = data;
    selectedColIdx = 0;
    renderAll();
    notify(`Loaded ${file.name} (${fmtInt(PAYLOAD.report.overview.total_rows)} rows)`);
  } catch (err) {
    notify(`Upload error: ${err.message}`, true);
  }
}

/* ---------------- Master Render ---------------- */

function renderAll() {
  const report = PAYLOAD.report;
  const ov = report.overview;
  if (selectedColIdx >= report.columns.length) selectedColIdx = 0;

  document.getElementById("docTitle").textContent = report.dataset;
  document.getElementById("docMeta").textContent =
    `${fmtInt(ov.total_rows)} rows · ${fmtInt(ov.total_columns)} columns · delimiter "${ov.delimiter}" · RUSTA v${report.version}`;
  document.getElementById("footerMeta").textContent =
    `Dataset: ${report.dataset} · Quality Score: ${ov.data_quality_score}/100`;

  renderSummaryReport();
  renderColumnInspector();
  renderSchemaTable();
  renderSampleRows();
  renderRawJson();
}

/* ---------------- 1. Summary Report ---------------- */

function renderSummaryReport() {
  const r = PAYLOAD.report;
  const ov = r.overview;
  const qb = r.quality_breakdown;

  const totalCells = ov.total_rows * ov.total_columns;
  const totalMissing = r.columns.reduce((sum, c) => sum + c.missing_values, 0);
  const missingPct = totalCells > 0 ? (totalMissing / totalCells) * 100 : 0;
  const uniqueRows = Math.max(0, ov.total_rows - ov.duplicate_rows);

  document.getElementById("kpiStrip").innerHTML = `
    <div class="kpi-cell">
      <div class="kpi-label">Total Records</div>
      <div class="kpi-number">${fmtInt(ov.total_rows)}</div>
      <div class="kpi-sub">${fmtInt(uniqueRows)} unique rows</div>
    </div>
    <div class="kpi-cell">
      <div class="kpi-label">Columns</div>
      <div class="kpi-number">${fmtInt(ov.total_columns)}</div>
      <div class="kpi-sub">delimiter "${escapeHtml(ov.delimiter)}"</div>
    </div>
    <div class="kpi-cell">
      <div class="kpi-label">Missing Cells</div>
      <div class="kpi-number">${fmtInt(totalMissing)}</div>
      <div class="kpi-sub">${fmtFloat(missingPct)}% of ${fmtInt(totalCells)} cells</div>
    </div>
    <div class="kpi-cell">
      <div class="kpi-label">Duplicate Rows</div>
      <div class="kpi-number">${fmtInt(ov.duplicate_rows)}</div>
      <div class="kpi-sub">${fmtFloat(ov.duplicate_percentage)}% duplicate rate</div>
    </div>
  `;

  const scoreCls =
    ov.data_quality_score >= 85 ? "score-ok" :
    ov.data_quality_score >= 60 ? "score-warn" : "score-err";
  const scoreLabel =
    ov.data_quality_score >= 85 ? "Healthy" :
    ov.data_quality_score >= 60 ? "Needs Review" : "Critical Issues";

  document.getElementById("qualitySummary").innerHTML = `
    <div class="score-row">
      <span class="score-big ${scoreCls}">${ov.data_quality_score}/100</span>
      <span class="section-note"><strong>${scoreLabel}</strong> · Heuristic quality index (total deduction: -${fmtFloat(100 - ov.data_quality_score)})</span>
    </div>
    <table class="kv-table">
      <tbody>
        <tr><td>Missing values penalty (40%)</td><td>-${fmtFloat(qb.missing_penalty)}</td></tr>
        <tr><td>Duplicate rows penalty (25%)</td><td>-${fmtFloat(qb.duplicate_penalty)}</td></tr>
        <tr><td>Inconsistent values penalty (20%)</td><td>-${fmtFloat(qb.inconsistency_penalty)}</td></tr>
        <tr><td>Column type consistency penalty (15%)</td><td>-${fmtFloat(qb.type_consistency_penalty)}</td></tr>
      </tbody>
    </table>
    <div class="formula-note">${escapeHtml(qb.formula)}</div>
  `;

  const typeCounts = {};
  r.columns.forEach((c) => {
    typeCounts[c.detected_type] = (typeCounts[c.detected_type] || 0) + 1;
  });
  const sortedTypes = Object.entries(typeCounts).sort((a, b) => b[1] - a[1]);

  document.getElementById("typeBreakdown").innerHTML = sortedTypes.map(([type, count]) => {
    const pct = (count / Math.max(1, r.columns.length)) * 100;
    return `
      <div class="type-bar-row">
        <span>${escapeHtml(type)}</span>
        <div class="bar-rail"><div class="bar-ink" style="width:${pct}%"></div></div>
        <span class="num-cell" style="text-align:right;">${count}</span>
      </div>
    `;
  }).join("");

  renderWarnings();

  document.getElementById("summaryTableWrap").innerHTML = `
    <table class="report-table">
      <thead>
        <tr>
          <th>#</th>
          <th>Column</th>
          <th>Detected Type</th>
          <th>Missing</th>
          <th>Consistency</th>
          <th>Profile Highlights</th>
        </tr>
      </thead>
      <tbody>
        ${r.columns.map((c) => {
          const highlight = c.numeric_stats
            ? `mean ${fmtFloat(c.numeric_stats.mean)} · median ${fmtFloat(c.numeric_stats.median)} · range [${fmtFloat(c.numeric_stats.minimum)}, ${fmtFloat(c.numeric_stats.maximum)}]`
            : (c.categorical_stats && c.categorical_stats.most_frequent
              ? `${fmtInt(c.categorical_stats.unique_count)} unique · top "${escapeHtml(c.categorical_stats.most_frequent.value)}" (${fmtInt(c.categorical_stats.most_frequent.count)})`
              : "All values missing");
          return `
            <tr style="cursor:pointer;" onclick="inspectColumn(${c.index})">
              <td class="num-cell">${c.index + 1}</td>
              <td><strong>${escapeHtml(c.name)}</strong></td>
              <td><span class="tag">${escapeHtml(c.detected_type)}</span></td>
              <td class="num-cell">${fmtInt(c.missing_values)} (${fmtFloat(c.missing_percentage)}%)</td>
              <td class="num-cell">${fmtFloat(c.type_consistency_percentage)}%</td>
              <td style="color:var(--ink-soft);">${highlight}</td>
            </tr>
          `;
        }).join("")}
      </tbody>
    </table>
  `;
}

function renderWarnings() {
  const r = PAYLOAD.report;
  const items = r.warnings.filter((w) => warningSeverityFilter === "all" || w.severity === warningSeverityFilter);
  const block = document.getElementById("warningsBlock");

  if (!items.length) {
    block.innerHTML = `<div class="callout callout-info"><span>No findings match this severity filter.</span></div>`;
    return;
  }

  block.innerHTML = `<div class="callout-list">${items.map((w) => {
    const cls = w.severity === "high" ? "callout-high" : w.severity === "warning" ? "callout-warning" : "callout-info";
    const tagCls = w.severity === "high" ? "tag-high" : w.severity === "warning" ? "tag-warning" : "tag-info";
    const col = w.column ? r.columns.find((c) => c.name === w.column) : null;
    const action = col ? `<button class="inspect-link" onclick="inspectColumn(${col.index})">Inspect column →</button>` : "";
    return `
      <div class="callout ${cls}">
        <div>
          <span class="tag ${tagCls}" style="margin-right:8px;">${escapeHtml(w.severity)}</span>
          <span>${escapeHtml(w.message)}</span>
        </div>
        ${action}
      </div>
    `;
  }).join("")}</div>`;
}

/* ---------------- 2. Column Inspector ---------------- */

function renderColumnInspector() {
  const r = PAYLOAD.report;
  const query = document.getElementById("colSearchInput").value.trim().toLowerCase();
  const cols = r.columns.filter((c) => c.name.toLowerCase().includes(query));

  document.getElementById("colList").innerHTML = cols.map((c) => {
    const active = c.index === selectedColIdx ? "active" : "";
    return `
      <li>
        <button class="col-item-btn ${active}" onclick="inspectColumn(${c.index})" type="button">
          <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${escapeHtml(c.name)}</span>
          <span class="tag">${escapeHtml(c.detected_type)}</span>
        </button>
      </li>
    `;
  }).join("");

  const col = r.columns[selectedColIdx];
  const detail = document.getElementById("colDetail");
  if (!col) {
    detail.innerHTML = `<p class="section-note">No columns available.</p>`;
    return;
  }

  const colWarnings = r.warnings.filter((w) => w.column === col.name);
  const warningsHtml = colWarnings.length
    ? `<div class="callout-list" style="margin-bottom:18px;">${colWarnings.map((w) => {
        const cls = w.severity === "high" ? "callout-high" : w.severity === "warning" ? "callout-warning" : "callout-info";
        return `<div class="callout ${cls}"><span>${escapeHtml(w.message)}</span></div>`;
      }).join("")}</div>`
    : "";

  let contentHtml = "";
  if (col.numeric_stats) {
    const ns = col.numeric_stats;
    contentHtml = `
      <div class="stats-pair">
        <table class="kv-table">
          <tbody>
            <tr><td>Valid Values</td><td>${fmtInt(ns.count)}</td></tr>
            <tr><td>Mean</td><td>${fmtFloat(ns.mean)}</td></tr>
            <tr><td>Median (P50)</td><td>${fmtFloat(ns.median)}</td></tr>
            <tr><td>Sample Std Dev</td><td>${fmtFloat(ns.std_dev)}</td></tr>
            <tr><td>Sum</td><td>${fmtFloat(ns.sum)}</td></tr>
            <tr><td>Unique Values</td><td>${fmtInt(ns.unique_values)}</td></tr>
          </tbody>
        </table>
        <table class="kv-table">
          <tbody>
            <tr><td>Minimum</td><td>${fmtFloat(ns.minimum)}</td></tr>
            <tr><td>Q1 (25th pct)</td><td>${fmtFloat(ns.q1)}</td></tr>
            <tr><td>Q3 (75th pct)</td><td>${fmtFloat(ns.q3)}</td></tr>
            <tr><td>Maximum</td><td>${fmtFloat(ns.maximum)}</td></tr>
            <tr><td>Interquartile Range (IQR)</td><td>${fmtFloat(ns.iqr)}</td></tr>
            <tr><td>IQR Outliers (1.5×IQR)</td><td>${fmtInt(ns.outlier_count)}</td></tr>
          </tbody>
        </table>
      </div>
      <div class="figure-block">
        <div class="figure-caption">Figure 1 — Value Distribution Histogram</div>
        ${renderHistogramFigure(ns)}
      </div>
      <div class="figure-block">
        <div class="figure-caption">Figure 2 — Box-and-Whisker Summary (Min, Q1, Median, Mean ◆, Q3, Max)</div>
        ${renderBoxPlotFigure(ns)}
      </div>
    `;
  } else if (col.categorical_stats) {
    const cs = col.categorical_stats;
    const freqRows = Object.entries(cs.frequency_distribution)
      .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
    const cardPct = cs.total_non_missing > 0 ? (cs.unique_count / cs.total_non_missing) * 100 : 0;

    contentHtml = `
      <table class="kv-table" style="margin-bottom:20px;">
        <tbody>
          <tr><td>Non-Missing Count</td><td>${fmtInt(cs.total_non_missing)}</td></tr>
          <tr><td>Unique Categories</td><td>${fmtInt(cs.unique_count)} (${fmtFloat(cardPct)}%)</td></tr>
          <tr><td>Most Frequent</td><td>${cs.most_frequent ? `${escapeHtml(cs.most_frequent.value)} (${fmtInt(cs.most_frequent.count)}, ${fmtFloat(cs.most_frequent.percentage)}%)` : "—"}</td></tr>
          <tr><td>Least Frequent</td><td>${cs.least_frequent ? `${escapeHtml(cs.least_frequent.value)} (${fmtInt(cs.least_frequent.count)}, ${fmtFloat(cs.least_frequent.percentage)}%)` : "—"}</td></tr>
        </tbody>
      </table>
      <div class="figure-block">
        <div class="figure-caption">Category Frequency Table</div>
        <div class="table-scroll" style="max-height:360px;overflow-y:auto;">
          <table class="report-table">
            <thead><tr><th>Value</th><th>Count</th><th>Share</th><th style="width:35%;">Proportion</th></tr></thead>
            <tbody>
              ${freqRows.map(([val, cnt]) => {
                const pct = cs.total_non_missing > 0 ? (cnt / cs.total_non_missing) * 100 : 0;
                return `
                  <tr>
                    <td>${escapeHtml(val)}</td>
                    <td class="num-cell">${fmtInt(cnt)}</td>
                    <td class="num-cell">${fmtFloat(pct)}%</td>
                    <td><div class="bar-rail"><div class="bar-ink" style="width:${pct}%"></div></div></td>
                  </tr>
                `;
              }).join("")}
            </tbody>
          </table>
        </div>
      </div>
    `;
  } else {
    contentHtml = `<p class="section-note">All values in this column are missing.</p>`;
  }

  detail.innerHTML = `
    <div class="detail-header">
      <div>
        <h2 class="detail-title">${escapeHtml(col.name)}</h2>
        <div class="section-note">Column #${col.index + 1} · Missing: ${fmtInt(col.missing_values)} (${fmtFloat(col.missing_percentage)}%) · Consistency: ${fmtFloat(col.type_consistency_percentage)}%</div>
      </div>
      <span class="tag">${escapeHtml(col.detected_type)}</span>
    </div>
    ${warningsHtml}
    ${contentHtml}
  `;

  bindFigureTooltips();
}

function renderHistogramFigure(ns) {
  const bins = ns.histogram || [];
  if (!bins.length) return `<p class="section-note">No histogram data available.</p>`;
  const W = 680, H = 190, padL = 36, padR = 16, padT = 14, padB = 30;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;
  const maxCnt = Math.max(1, ...bins.map((b) => b.count));
  const step = plotW / bins.length;

  const bars = bins.map((b, i) => {
    const h = (b.count / maxCnt) * plotH;
    const x = padL + i * step + 3;
    const y = padT + (plotH - h);
    const w = Math.max(4, step - 6);
    const pct = ns.count > 0 ? (b.count / ns.count) * 100 : 0;
    const tip = `[${fmtFloat(b.start)}, ${fmtFloat(b.end)}] : ${fmtInt(b.count)} rows (${fmtFloat(pct)}%)`;
    return `<rect class="fig-tip" data-tip="${escapeHtml(tip)}" x="${x}" y="${y}" width="${w}" height="${h}" fill="#b7410e" stroke="#8f2d06" stroke-width="1" opacity="0.88" />`;
  }).join("");

  return `
    <svg viewBox="0 0 ${W} ${H}" style="width:100%;height:auto;display:block;">
      <line x1="${padL}" y1="${padT + plotH}" x2="${W - padR}" y2="${padT + plotH}" stroke="#4a372f" stroke-width="1.2" />
      <line x1="${padL}" y1="${padT}" x2="${padL}" y2="${padT + plotH}" stroke="#4a372f" stroke-width="1.2" />
      <text x="${padL - 6}" y="${padT + 9}" text-anchor="end" fill="#7c665b" font-size="10" font-family="monospace">${maxCnt}</text>
      <text x="${padL - 6}" y="${padT + plotH}" text-anchor="end" fill="#7c665b" font-size="10" font-family="monospace">0</text>
      ${bars}
      <text x="${padL}" y="${H - 8}" fill="#7c665b" font-size="10" font-family="monospace">${fmtFloat(ns.minimum)}</text>
      <text x="${padL + plotW / 2}" y="${H - 8}" text-anchor="middle" fill="#7c665b" font-size="10" font-family="monospace">${fmtFloat((ns.minimum + ns.maximum) / 2)}</text>
      <text x="${W - padR}" y="${H - 8}" text-anchor="end" fill="#7c665b" font-size="10" font-family="monospace">${fmtFloat(ns.maximum)}</text>
    </svg>
  `;
}

function renderBoxPlotFigure(ns) {
  const W = 680, H = 92, padL = 36, padR = 36;
  const span = Math.max(1e-9, ns.maximum - ns.minimum);
  const sx = (v) => padL + ((v - ns.minimum) / span) * (W - padL - padR);
  const xMin = sx(ns.minimum), xQ1 = sx(ns.q1), xMed = sx(ns.median), xQ3 = sx(ns.q3), xMax = sx(ns.maximum), xMean = sx(ns.mean);
  const y = 38;

  return `
    <svg viewBox="0 0 ${W} ${H}" style="width:100%;height:auto;display:block;">
      <line x1="${xMin}" y1="${y}" x2="${xMax}" y2="${y}" stroke="#7c665b" stroke-width="1.5" />
      <line x1="${xMin}" y1="${y - 10}" x2="${xMin}" y2="${y + 10}" stroke="#7c665b" stroke-width="1.5" />
      <line x1="${xMax}" y1="${y - 10}" x2="${xMax}" y2="${y + 10}" stroke="#7c665b" stroke-width="1.5" />
      <rect x="${xQ1}" y="${y - 15}" width="${Math.max(2, xQ3 - xQ1)}" height="30" fill="#fceddf" stroke="#b7410e" stroke-width="1.75" />
      <line x1="${xMed}" y1="${y - 15}" x2="${xMed}" y2="${y + 15}" stroke="#8f2d06" stroke-width="2.5" />
      <polygon class="fig-tip" data-tip="Mean: ${fmtFloat(ns.mean)}" points="${xMean},${y - 6} ${xMean + 6},${y} ${xMean},${y + 6} ${xMean - 6},${y}" fill="#15803d" />
      <text x="${xMin}" y="76" text-anchor="middle" fill="#7c665b" font-size="10" font-family="monospace">min ${fmtFloat(ns.minimum)}</text>
      <text x="${xMed}" y="14" text-anchor="middle" fill="#8f2d06" font-size="10" font-family="monospace">median ${fmtFloat(ns.median)}</text>
      <text x="${xMax}" y="76" text-anchor="middle" fill="#7c665b" font-size="10" font-family="monospace">max ${fmtFloat(ns.maximum)}</text>
    </svg>
  `;
}

function bindFigureTooltips() {
  const tip = document.getElementById("figureTip");
  document.querySelectorAll(".fig-tip").forEach((el) => {
    el.addEventListener("mousemove", (e) => {
      tip.textContent = el.dataset.tip;
      tip.style.display = "block";
      tip.style.left = `${e.clientX + 10}px`;
      tip.style.top = `${e.clientY - 28}px`;
    });
    el.addEventListener("mouseleave", () => {
      tip.style.display = "none";
    });
  });
}

/* ---------------- 3. Schema Table ---------------- */

function renderSchemaTable() {
  const r = PAYLOAD.report;
  const types = ["all", ...new Set(r.columns.map((c) => c.detected_type))];
  document.getElementById("schemaTypeFilters").innerHTML = types.map((t) =>
    `<button class="text-filter ${schemaTypeFilter === t ? "active" : ""}" data-stype="${escapeHtml(t)}" type="button">${t === "all" ? "All" : escapeHtml(t)}</button>`
  ).join("");

  document.querySelectorAll("[data-stype]").forEach((btn) => {
    btn.addEventListener("click", () => {
      schemaTypeFilter = btn.dataset.stype;
      renderSchemaTable();
    });
  });

  const q = document.getElementById("schemaSearchInput").value.trim().toLowerCase();
  const filtered = r.columns.filter((c) =>
    (schemaTypeFilter === "all" || c.detected_type === schemaTypeFilter) &&
    c.name.toLowerCase().includes(q)
  );

  const keyFn = (c, k) => {
    if (k === "name") return c.name.toLowerCase();
    if (k === "type") return c.detected_type;
    if (k === "missing") return c.missing_percentage;
    if (k === "consistency") return c.type_consistency_percentage;
    if (k === "unique") return c.numeric_stats ? c.numeric_stats.unique_values : (c.categorical_stats ? c.categorical_stats.unique_count : 0);
    return c.index;
  };

  const sorted = [...filtered].sort((a, b) => {
    const va = keyFn(a, schemaSort.key), vb = keyFn(b, schemaSort.key);
    if (va < vb) return -1 * schemaSort.dir;
    if (va > vb) return 1 * schemaSort.dir;
    return 0;
  });

  const th = (key, label) => {
    const mark = schemaSort.key === key ? (schemaSort.dir > 0 ? " ▲" : " ▼") : "";
    return `<th class="sortable" data-sort="${key}">${label}${mark}</th>`;
  };

  document.getElementById("schemaTableWrap").innerHTML = `
    <table class="report-table">
      <thead>
        <tr>
          ${th("index", "#")}
          ${th("name", "Column")}
          ${th("type", "Type")}
          ${th("missing", "Missing")}
          ${th("consistency", "Consistency")}
          ${th("unique", "Unique")}
          <th>Summary</th>
        </tr>
      </thead>
      <tbody>
        ${sorted.map((c) => {
          const uniq = c.numeric_stats ? c.numeric_stats.unique_values : (c.categorical_stats ? c.categorical_stats.unique_count : 0);
          const sumText = c.numeric_stats
            ? `mean ${fmtFloat(c.numeric_stats.mean)}, median ${fmtFloat(c.numeric_stats.median)}`
            : (c.categorical_stats && c.categorical_stats.most_frequent
              ? `top "${escapeHtml(c.categorical_stats.most_frequent.value)}" (${fmtInt(c.categorical_stats.most_frequent.count)})`
              : "All missing");
          return `
            <tr style="cursor:pointer;" onclick="inspectColumn(${c.index})">
              <td class="num-cell">${c.index + 1}</td>
              <td><strong>${escapeHtml(c.name)}</strong></td>
              <td><span class="tag">${escapeHtml(c.detected_type)}</span></td>
              <td class="num-cell">${fmtInt(c.missing_values)} (${fmtFloat(c.missing_percentage)}%)</td>
              <td class="num-cell">${fmtFloat(c.type_consistency_percentage)}%</td>
              <td class="num-cell">${fmtInt(uniq)}</td>
              <td>${sumText}</td>
            </tr>
          `;
        }).join("")}
      </tbody>
    </table>
  `;

  document.querySelectorAll("th.sortable").forEach((el) => {
    el.addEventListener("click", () => {
      const k = el.dataset.sort;
      if (schemaSort.key === k) schemaSort.dir *= -1;
      else schemaSort = { key: k, dir: 1 };
      renderSchemaTable();
    });
  });
}

/* ---------------- 4. Sample Rows ---------------- */

function renderSampleRows() {
  const pv = PAYLOAD.preview;
  const r = PAYLOAD.report;
  const flaggedOnly = document.getElementById("flaggedOnlyCheck").checked;
  const q = document.getElementById("sampleSearchInput").value.trim().toLowerCase();

  document.getElementById("sampleNote").textContent = pv.rows.length
    ? `Showing ${pv.rows.length}${pv.truncated ? ` of ${fmtInt(r.overview.total_rows)}` : ""} rows · Amber cells = missing, underlined red = type mismatch, DUP = duplicate row`
    : "No sample rows available.";

  const rows = pv.rows.filter((row) => {
    const flagged = row.is_duplicate || row.cells.some((c) => c.is_missing || c.is_inconsistent);
    if (flaggedOnly && !flagged) return false;
    if (!q) return true;
    return row.cells.some((c) => c.value.toLowerCase().includes(q));
  });

  if (!pv.headers.length) {
    document.getElementById("sampleTableWrap").innerHTML = `<p class="section-note" style="padding:14px;">No columns found.</p>`;
    return;
  }

  document.getElementById("sampleTableWrap").innerHTML = `
    <table class="report-table">
      <thead>
        <tr>
          <th>Row</th>
          ${pv.headers.map((h) => `<th>${escapeHtml(h)}</th>`).join("")}
        </tr>
      </thead>
      <tbody>
        ${rows.map((row) => `
          <tr class="${row.is_duplicate ? "row-dup" : ""}">
            <td class="num-cell">
              ${row.row_number}
              ${row.is_duplicate ? `<span class="tag tag-info" style="margin-left:6px;">DUP</span>` : ""}
            </td>
            ${row.cells.map((cell, ci) => {
              if (cell.is_missing) return `<td class="cell-missing">missing</td>`;
              if (cell.is_inconsistent) {
                const expected = r.columns[ci] ? r.columns[ci].detected_type : "Text";
                return `<td class="cell-invalid" title="Expected ${escapeHtml(expected)}">${escapeHtml(cell.value)}</td>`;
              }
              return `<td>${escapeHtml(cell.value)}</td>`;
            }).join("")}
          </tr>
        `).join("")}
      </tbody>
    </table>
  `;
}

/* ---------------- 5. Raw JSON ---------------- */

function renderRawJson() {
  const q = document.getElementById("jsonSearchInput").value.trim().toLowerCase();
  const formatted = JSON.stringify(PAYLOAD.report, null, 2);
  document.getElementById("jsonOutput").textContent = q
    ? formatted.split("\n").filter((l) => l.toLowerCase().includes(q)).join("\n")
    : formatted;
}

/* ---------------- Event Listeners ---------------- */

document.querySelectorAll(".nav-tab").forEach((btn) => {
  btn.addEventListener("click", () => switchTab(btn.dataset.tab));
});

document.querySelectorAll("#warnFilters .text-filter").forEach((btn) => {
  btn.addEventListener("click", () => {
    warningSeverityFilter = btn.dataset.sev;
    document.querySelectorAll("#warnFilters .text-filter").forEach((b) => b.classList.toggle("active", b === btn));
    renderWarnings();
  });
});

document.getElementById("colSearchInput").addEventListener("input", renderColumnInspector);
document.getElementById("schemaSearchInput").addEventListener("input", renderSchemaTable);
document.getElementById("sampleSearchInput").addEventListener("input", renderSampleRows);
document.getElementById("flaggedOnlyCheck").addEventListener("change", renderSampleRows);
document.getElementById("jsonSearchInput").addEventListener("input", renderRawJson);

document.getElementById("uploadBtn").addEventListener("click", () => document.getElementById("csvFileInput").click());
document.getElementById("csvFileInput").addEventListener("change", (e) => {
  uploadCsvFile(e.target.files[0]);
  e.target.value = "";
});

document.getElementById("downloadJsonBtn").addEventListener("click", () => {
  if (!PAYLOAD) return;
  const blob = new Blob([JSON.stringify(PAYLOAD.report, null, 2)], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `${PAYLOAD.report.dataset.replace(/\.[^.]+$/, "")}_report.json`;
  a.click();
  URL.revokeObjectURL(url);
});

document.getElementById("copyJsonBtn").addEventListener("click", async () => {
  if (!PAYLOAD) return;
  try {
    await navigator.clipboard.writeText(JSON.stringify(PAYLOAD.report, null, 2));
    notify("Copied JSON report to clipboard");
  } catch {
    notify("Clipboard copy unavailable", true);
  }
});

document.getElementById("printBtn").addEventListener("click", () => window.print());

loadInitialDashboard();
