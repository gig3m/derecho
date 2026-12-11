(() => {
  // 1. Theme toggle persisted in localStorage
  const root = document.documentElement;
  const saved = localStorage.getItem("derecho_theme");
  if (saved === "light" || saved === "dark") {
    root.setAttribute("data-theme", saved);
  }

  const toggleBtn = document.getElementById("theme-toggle");
  const isDark = () => {
    const attr = root.getAttribute("data-theme");
    if (attr === "dark") return true;
    if (attr === "light") return false;
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
  };

  let renderMainChart = null;
  if (toggleBtn) {
    toggleBtn.addEventListener("click", () => {
      const next = isDark() ? "light" : "dark";
      root.setAttribute("data-theme", next);
      localStorage.setItem("derecho_theme", next);
      if (renderMainChart) renderMainChart(-1);
      renderSparklines();
    });
  }

  // 1b. Borderless three-dot action menu (header kebab)
  document.querySelectorAll(".kebab-wrap").forEach((wrap) => {
    const trigger = wrap.querySelector(".kebab-trigger");
    const flyout = wrap.querySelector(".kebab-flyout");
    if (!trigger || !flyout) return;
    const items = () => Array.from(flyout.querySelectorAll(".kebab-item"));
    const setOpen = (open) => {
      trigger.setAttribute("aria-expanded", open ? "true" : "false");
      flyout.hidden = !open;
    };
    trigger.addEventListener("click", (e) => {
      e.stopPropagation();
      setOpen(flyout.hidden);
    });
    trigger.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown" || e.key === "Enter" || e.key === " ") {
        if (flyout.hidden && e.key === "ArrowDown") {
          e.preventDefault();
          setOpen(true);
          items()[0]?.focus();
        }
      }
    });
    flyout.addEventListener("keydown", (e) => {
      const list = items();
      if (!list.length) return;
      const idx = list.indexOf(document.activeElement);
      if (e.key === "ArrowDown") {
        e.preventDefault();
        list[(idx + 1) % list.length].focus();
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        list[(idx - 1 + list.length) % list.length].focus();
      } else if (e.key === "Home") {
        e.preventDefault();
        list[0].focus();
      } else if (e.key === "End") {
        e.preventDefault();
        list[list.length - 1].focus();
      }
    });
    flyout.addEventListener("click", (e) => {
      if (e.target.closest(".kebab-item")) setOpen(false);
    });
    document.addEventListener("click", (e) => {
      if (!flyout.hidden && !wrap.contains(e.target)) setOpen(false);
    });
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && !flyout.hidden) {
        setOpen(false);
        trigger.focus();
      }
    });
    wrap.addEventListener("focusout", (e) => {
      if (!flyout.hidden && e.relatedTarget && !wrap.contains(e.relatedTarget)) {
        setOpen(false);
      }
    });
  });

  // 2. Site switcher (preserves active KPI slice page if on /sites/{id}/{slice})
  const siteSelect = document.getElementById("site-select");
  if (siteSelect) {
    siteSelect.addEventListener("change", () => {
      const cur = new URL(window.location.href);
      const hours = cur.searchParams.get("hours");
      const sliceMatch = cur.pathname.match(/^\/sites\/[^/]+\/([^/]+)$/);
      let next;
      if (sliceMatch && siteSelect.value && siteSelect.value !== "all") {
        next = new URL(
          `/sites/${encodeURIComponent(siteSelect.value)}/${sliceMatch[1]}`,
          window.location.origin
        );
      } else {
        next = new URL("/", window.location.origin);
        if (siteSelect.value && siteSelect.value !== "all") {
          next.searchParams.set("site", siteSelect.value);
        }
      }
      if (hours) next.searchParams.set("hours", hours);
      window.location.href = next.toString();
    });
  }

  // 3. Format relative timestamps in recent activity table
  function formatTimestamps(scope) {
    const nowSec = Math.floor(Date.now() / 1000);
    scope.querySelectorAll("[data-ts]").forEach((el) => {
      const ts = Number(el.dataset.ts || "0");
      if (!ts) return;
      const diff = Math.max(0, nowSec - ts);
      if (diff < 60) el.textContent = `${diff}s ago`;
      else if (diff < 3600) el.textContent = `${Math.floor(diff / 60)}m ago`;
      else if (diff < 86400) el.textContent = `${Math.floor(diff / 3600)}h ago`;
      else el.textContent = `${Math.floor(diff / 86400)}d ago`;
    });
  }
  formatTimestamps(document);

  // 3b. In-place tab & pagination swap for Recent activity (zero scroll jump)
  const recentEl = document.getElementById("recent");
  if (recentEl) {
    recentEl.addEventListener("click", async (e) => {
      const link = e.target.closest(".segmented a, .pager a");
      if (!link || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      e.preventDefault();
      try {
        const res = await fetch(link.href, { credentials: "same-origin" });
        if (!res.ok) {
          window.location.href = link.href;
          return;
        }
        const doc = new DOMParser().parseFromString(await res.text(), "text/html");
        const next = doc.getElementById("recent");
        if (next) {
          recentEl.innerHTML = next.innerHTML;
          formatTimestamps(recentEl);
          history.replaceState(null, "", link.href);
        }
      } catch (_) {
        window.location.href = link.href;
      }
    });
  }

  // 3b. Format byte counts in AI requests table
  document.querySelectorAll("[data-bytes]").forEach((el) => {
    const b = Number(el.dataset.bytes || "0");
    if (b >= 1024 * 1024) el.textContent = `${(b / (1024 * 1024)).toFixed(1)} MB`;
    else if (b >= 1024) el.textContent = `${(b / 1024).toFixed(1)} KB`;
    else el.textContent = `${b} B`;
  });

  // 3b1. Cap breakdown tables to 8 visible rows with an inline Show all / Show top 8 toggle
  const TABLE_COLLAPSE_LIMIT = 8;
  document.querySelectorAll(".grid-2 .block .table-scroll").forEach((wrap) => {
    const tbody = wrap.querySelector("tbody");
    if (!tbody) return;
    const rows = Array.from(tbody.querySelectorAll("tr"));
    if (rows.length <= TABLE_COLLAPSE_LIMIT) return;
    let expanded = false;
    const apply = () => {
      rows.forEach((tr, idx) => {
        tr.classList.toggle("row-collapsed", !expanded && idx >= TABLE_COLLAPSE_LIMIT);
      });
      btn.textContent = expanded ? `Show top ${TABLE_COLLAPSE_LIMIT}` : `Show all (${rows.length})`;
    };
    const bar = document.createElement("div");
    bar.className = "table-expand";
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "expand-btn";
    btn.addEventListener("click", () => {
      expanded = !expanded;
      apply();
    });
    bar.appendChild(btn);
    wrap.insertAdjacentElement("afterend", bar);
    apply();
  });

  // 3b2. Manual d.js probe trigger on Fleet Health & Settings
  const probeBtn = document.getElementById("probe-btn");
  if (probeBtn) {
    probeBtn.addEventListener("click", async () => {
      probeBtn.disabled = true;
      probeBtn.textContent = "Checking...";
      try {
        await fetch("/api/v1/probe", { method: "POST", credentials: "same-origin" });
        window.location.reload();
      } catch (_) {
        probeBtn.disabled = false;
        probeBtn.textContent = "Check d.js";
      }
    });
  }

  // 3b3. Webhook test trigger on Settings
  const whTestBtn = document.getElementById("webhook-test-btn");
  const whTestStatus = document.getElementById("webhook-test-status");
  if (whTestBtn) {
    whTestBtn.addEventListener("click", async () => {
      whTestBtn.disabled = true;
      whTestBtn.textContent = "Sending...";
      if (whTestStatus) whTestStatus.textContent = "";
      try {
        const res = await fetch("/api/v1/webhooks/test", {
          method: "POST",
          credentials: "same-origin",
        });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = await res.json();
        const results = Array.isArray(data) ? data : (data.results || []);
        const delivered = results.filter((r) => r.ok).length;
        const total = results.length;
        if (whTestStatus) {
          whTestStatus.textContent = `Delivered ${delivered}/${total}`;
        }
      } catch (err) {
        if (whTestStatus) whTestStatus.textContent = `Failed: ${err.message}`;
      } finally {
        whTestBtn.disabled = false;
        whTestBtn.textContent = "Send test";
      }
    });
  }

  // 3b4. Copy snippet buttons on Settings
  document.querySelectorAll(".copy-btn").forEach((btn) => {
    let resetTimer = null;
    btn.addEventListener("click", async () => {
      const text = btn.dataset.copy || "";
      if (!text) return;
      let copied = false;
      try {
        if (navigator.clipboard && navigator.clipboard.writeText) {
          await navigator.clipboard.writeText(text);
          copied = true;
        }
      } catch (_) {}
      if (!copied) {
        try {
          const ta = document.createElement("textarea");
          ta.value = text;
          ta.style.position = "fixed";
          ta.style.opacity = "0";
          document.body.appendChild(ta);
          ta.select();
          copied = document.execCommand("copy");
          document.body.removeChild(ta);
        } catch (_) {}
      }
      if (resetTimer) clearTimeout(resetTimer);
      btn.textContent = copied ? "Copied" : "Copy failed";
      resetTimer = setTimeout(() => {
        btn.textContent = "Copy";
      }, 1400);
    });
  });

  // 3c. Cross-property mini sparklines + continuous time-bucket densification
  const getVar = (name) =>
    getComputedStyle(document.documentElement).getPropertyValue(name).trim();

  function localDayStartSec(tsSec) {
    const d = new Date(tsSec * 1000);
    d.setHours(0, 0, 0, 0);
    return Math.floor(d.getTime() / 1000);
  }

  function traceMonotoneSpline(ctx, coords) {
    const n = coords.length;
    if (n === 0) return;
    ctx.moveTo(coords[0][0], coords[0][1]);
    if (n === 1) return;
    if (n === 2) {
      ctx.lineTo(coords[1][0], coords[1][1]);
      return;
    }
    const dx = new Array(n - 1);
    const dy = new Array(n - 1);
    const slopes = new Array(n - 1);
    for (let i = 0; i < n - 1; i++) {
      dx[i] = coords[i + 1][0] - coords[i][0];
      dy[i] = coords[i + 1][1] - coords[i][1];
      slopes[i] = dx[i] !== 0 ? dy[i] / dx[i] : 0;
    }
    const tangents = new Array(n);
    tangents[0] = slopes[0] === 0 ? 0 : slopes[0];
    tangents[n - 1] = slopes[n - 2] === 0 ? 0 : slopes[n - 2];
    for (let i = 1; i < n - 1; i++) {
      if (slopes[i - 1] * slopes[i] <= 0) {
        tangents[i] = 0;
      } else {
        const w1 = dx[i - 1] + 2 * dx[i];
        const w2 = 2 * dx[i - 1] + dx[i];
        tangents[i] = (w1 + w2) / (w1 / slopes[i - 1] + w2 / slopes[i]);
      }
    }
    for (let i = 0; i < n - 1; i++) {
      if (slopes[i] === 0) {
        tangents[i] = 0;
        tangents[i + 1] = 0;
      } else {
        const a = tangents[i] / slopes[i];
        const b = tangents[i + 1] / slopes[i];
        const h = Math.hypot(a, b);
        if (h > 3) {
          const t = 3 / h;
          tangents[i] = t * a * slopes[i];
          tangents[i + 1] = t * b * slopes[i];
        }
      }
    }
    for (let i = 0; i < n - 1; i++) {
      const [x0, y0] = coords[i];
      const [x1, y1] = coords[i + 1];
      const seg = dx[i] / 3;
      ctx.bezierCurveTo(
        x0 + seg,
        y0 + tangents[i] * seg,
        x1 - seg,
        y1 - tangents[i + 1] * seg,
        x1,
        y1
      );
    }
  }

  function densifySeries(rawPoints, hours) {
    if (!Array.isArray(rawPoints) || !rawPoints.length) return [];
    const spanHours = Number(hours) || 24;
    const nowSec = Math.floor(Date.now() / 1000);
    let maxTs = 0;
    for (const p of rawPoints) {
      if (p.hour_ts > maxTs) maxTs = p.hour_ts;
    }
    const anchorSec = Math.max(nowSec, maxTs);

    if (spanHours <= 720) {
      const step = spanHours <= 168 ? 3600 : 6 * 3600;
      const endBucket = Math.floor(anchorSec / step) * step;
      const startBucket = endBucket - spanHours * 3600;
      const byBucket = new Map();
      for (const pt of rawPoints) {
        const b = Math.floor(pt.hour_ts / step) * step;
        const prev = byBucket.get(b);
        if (prev) {
          prev.pageviews = (prev.pageviews || 0) + (pt.pageviews || 0);
          prev.ai_crawler_hits = (prev.ai_crawler_hits || 0) + (pt.ai_crawler_hits || 0);
          prev.bot_hits = (prev.bot_hits || 0) + (pt.bot_hits || 0);
        } else {
          byBucket.set(b, {
            hour_ts: b,
            pageviews: pt.pageviews || 0,
            ai_crawler_hits: pt.ai_crawler_hits || 0,
            bot_hits: pt.bot_hits || 0,
          });
        }
      }
      const dense = [];
      for (let b = startBucket; b <= endBucket; b += step) {
        dense.push(byBucket.get(b) || { hour_ts: b, pageviews: 0, ai_crawler_hits: 0, bot_hits: 0 });
      }
      return dense;
    }

    const days = Math.max(2, Math.round(spanHours / 24));
    const endDate = new Date(localDayStartSec(anchorSec) * 1000);
    const byDay = new Map();
    for (const pt of rawPoints) {
      const dayTs = localDayStartSec(pt.hour_ts);
      const prev = byDay.get(dayTs);
      if (prev) {
        prev.pageviews = (prev.pageviews || 0) + (pt.pageviews || 0);
        prev.ai_crawler_hits = (prev.ai_crawler_hits || 0) + (pt.ai_crawler_hits || 0);
        prev.bot_hits = (prev.bot_hits || 0) + (pt.bot_hits || 0);
      } else {
        byDay.set(dayTs, {
          hour_ts: dayTs,
          pageviews: pt.pageviews || 0,
          ai_crawler_hits: pt.ai_crawler_hits || 0,
          bot_hits: pt.bot_hits || 0,
        });
      }
    }
    const dense = [];
    for (let i = days - 1; i >= 0; i--) {
      const d = new Date(endDate);
      d.setDate(endDate.getDate() - i);
      const dayTs = Math.floor(d.getTime() / 1000);
      dense.push(byDay.get(dayTs) || { hour_ts: dayTs, pageviews: 0, ai_crawler_hits: 0, bot_hits: 0 });
    }
    return dense;
  }

  function renderSparklines() {
    const canvases = document.querySelectorAll("canvas.sparkline");
    if (!canvases.length) return;
    const dpr = window.devicePixelRatio || 1;
    const humanColor = getVar("--human") || "#e04f00";
    const humanFill = getVar("--human-fill") || "rgba(224, 79, 0, 0.12)";
    const reqColor = getVar("--bot") || "#64748b";
    const reqFill = "rgba(100, 116, 139, 0.14)";
    const aiColor = getVar("--ai") || "#2563eb";
    const borderColor = getVar("--border") || "#c7cbd3";

    canvases.forEach((cv) => {
      const rawPts = JSON.parse(cv.dataset.series || "[]");
      const pts = densifySeries(rawPts, cv.dataset.hours);
      const isReq = cv.dataset.mode === "requests";
      const primaryColor = isReq ? reqColor : humanColor;
      const primaryFill = isReq ? reqFill : humanFill;
      const w = cv.clientWidth || 148;
      const h = cv.clientHeight || 92;
      cv.width = Math.round(w * dpr);
      cv.height = Math.round(h * dpr);
      const ctx = cv.getContext("2d");
      ctx.scale(dpr, dpr);

      const pad = { top: 8, right: 4, bottom: 8, left: 4 };
      const cw = w - pad.left - pad.right;
      const ch = h - pad.top - pad.bottom;

      // Subtle baseline
      ctx.strokeStyle = borderColor;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(pad.left, pad.top + ch + 0.5);
      ctx.lineTo(pad.left + cw, pad.top + ch + 0.5);
      ctx.stroke();

      if (!pts.length) return;
      const maxVal = Math.max(
        1,
        ...pts.map((p) => Math.max(p.pageviews || 0, p.ai_crawler_hits || 0))
      );

      const xPos = (i) =>
        pts.length === 1 ? pad.left + cw / 2 : pad.left + (cw * i) / (pts.length - 1);

      const draw = (key, stroke, fill) => {
        const coords = pts.map((pt, idx) => [
          xPos(idx),
          pad.top + ch - ((pt[key] || 0) / maxVal) * ch,
        ]);
        ctx.beginPath();
        traceMonotoneSpline(ctx, coords);
        ctx.strokeStyle = stroke;
        ctx.lineWidth = 1.75;
        ctx.lineJoin = "round";
        ctx.stroke();

        if (fill && pts.length > 1) {
          ctx.lineTo(xPos(pts.length - 1), pad.top + ch);
          ctx.lineTo(xPos(0), pad.top + ch);
          ctx.closePath();
          ctx.fillStyle = fill;
          ctx.fill();
        }
        if (pts.length === 1) {
          const x = xPos(0);
          const y = pad.top + ch - ((pts[0][key] || 0) / maxVal) * ch;
          ctx.beginPath();
          ctx.arc(x, y, 3, 0, Math.PI * 2);
          ctx.fillStyle = stroke;
          ctx.fill();
        }
      };

      draw("pageviews", primaryColor, primaryFill);
      draw("ai_crawler_hits", aiColor, null);
    });
  }

  renderSparklines();
  window.addEventListener("resize", renderSparklines);

  // 4. Interactive traffic canvas chart (hourly for <=48h, daily for 7d/30d/90d)
  const canvas = document.getElementById("ts-chart");
  const tooltip = document.getElementById("chart-tooltip");
  if (!canvas) return;
  const chartHours = Number(canvas.dataset.hours || "24") || 24;
  const isDailyAxis = chartHours > 48;
  const isDailyTip = chartHours > 720;
  const overviewSeries = JSON.parse(canvas.dataset.series || "[]");
  let data = densifySeries(overviewSeries, chartHours);
  if (!data.length) return;

  const axisFmt =
    typeof Intl !== "undefined" && Intl.DateTimeFormat
      ? new Intl.DateTimeFormat(
          undefined,
          isDailyAxis
            ? { month: "short", day: "numeric" }
            : { hour: "2-digit", minute: "2-digit", hour12: false }
        )
      : null;
  const tipFmt =
    typeof Intl !== "undefined" && Intl.DateTimeFormat
      ? new Intl.DateTimeFormat(
          undefined,
          isDailyTip
            ? { month: "short", day: "numeric", year: "numeric" }
            : {
                month: "short",
                day: "numeric",
                hour: "numeric",
                minute: "2-digit",
                timeZoneName: "short",
              }
        )
      : null;
  const fmtAxis = (ts) => {
    const d = new Date(ts * 1000);
    return axisFmt ? axisFmt.format(d) : d.toISOString().slice(5, 16).replace("T", " ");
  };
  const fmtTooltip = (ts) => {
    const d = new Date(ts * 1000);
    return tipFmt ? tipFmt.format(d) : d.toISOString().slice(5, 16).replace("T", " ") + " UTC";
  };

  let geometry = { pad: { top: 14, right: 16, bottom: 26, left: 42 }, cw: 0, ch: 0, w: 0, h: 0 };

  function xFor(idx) {
    if (data.length === 1) return geometry.pad.left + geometry.cw / 2;
    return geometry.pad.left + (geometry.cw * idx) / (data.length - 1);
  }

  function renderChart(hoverIdx) {
    const dpr = window.devicePixelRatio || 1;
    const w = canvas.clientWidth || 800;
    const h = canvas.clientHeight || 230;
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    const ctx = canvas.getContext("2d");
    ctx.scale(dpr, dpr);

    const pad = { top: 14, right: 16, bottom: 26, left: 42 };
    const cw = w - pad.left - pad.right;
    const ch = h - pad.top - pad.bottom;
    geometry = { pad, cw, ch, w, h };

    const isReqMode = canvas.dataset.mode === "requests";
    const isAiTone = canvas.dataset.tone === "ai";
    const isSingle = canvas.dataset.single === "true";
    const gridColor = getVar("--border") || "#c7cbd3";
    const mutedColor = getVar("--text-muted") || "#525763";
    const primaryColor = canvas.dataset.tone === "assistant" ? getVar("--ok") : isAiTone
      ? getVar("--ai") || "#2563eb"
      : isReqMode
      ? getVar("--bot") || "#64748b"
      : getVar("--human") || "#e04f00";
    const primaryFill = canvas.dataset.tone === "assistant" ? getVar("--ok-fill") : isAiTone
      ? "rgba(37, 99, 235, 0.14)"
      : isReqMode
      ? "rgba(100, 116, 139, 0.14)"
      : getVar("--human-fill") || "rgba(224, 79, 0, 0.12)";
    const aiColor = getVar("--ai") || "#2563eb";
    const surfaceColor = getVar("--surface") || "#f4f4f6";

    const rawMaxVal = Math.max(
      1,
      ...data.map((d) =>
        isSingle ? d.pageviews || 0 : Math.max(d.pageviews || 0, d.ai_crawler_hits || 0)
      )
    );
    const maxVal = (() => {
      if (rawMaxVal <= 3) return 3;
      const roughStep = rawMaxVal / 3;
      const mag = Math.pow(10, Math.floor(Math.log10(roughStep)));
      const norm = roughStep / mag;
      const niceSteps = [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10];
      const niceNorm = niceSteps.find((s) => s >= norm) || 10;
      return Math.round(niceNorm * mag * 3);
    })();

    ctx.font = "12px Inter, system-ui, sans-serif";
    ctx.fillStyle = mutedColor;
    ctx.strokeStyle = gridColor;
    ctx.lineWidth = 1;

    for (let i = 0; i <= 3; i++) {
      const y = Math.round(pad.top + (ch * i) / 3) + 0.5;
      ctx.beginPath();
      ctx.moveTo(pad.left, y);
      ctx.lineTo(w - pad.right, y);
      ctx.stroke();
      const val = Math.round(maxVal * (1 - i / 3));
      ctx.fillText(val.toLocaleString(), 4, y + 4);
    }

    const drawSeries = (key, stroke, fill) => {
      const coords = data.map((pt, idx) => [
        xFor(idx),
        pad.top + ch - ((pt[key] || 0) / maxVal) * ch,
      ]);
      ctx.beginPath();
      traceMonotoneSpline(ctx, coords);
      ctx.strokeStyle = stroke;
      ctx.lineWidth = 2;
      ctx.lineJoin = "round";
      ctx.stroke();

      if (fill && data.length > 1) {
        ctx.lineTo(xFor(data.length - 1), pad.top + ch);
        ctx.lineTo(xFor(0), pad.top + ch);
        ctx.closePath();
        ctx.fillStyle = fill;
        ctx.fill();
      }
      if (data.length === 1) {
        const x = xFor(0);
        const y = pad.top + ch - ((data[0][key] || 0) / maxVal) * ch;
        ctx.beginPath();
        ctx.arc(x, y, 4, 0, Math.PI * 2);
        ctx.fillStyle = stroke;
        ctx.fill();
      }
    };

    drawSeries("pageviews", primaryColor, primaryFill);
    if (!isSingle) {
      drawSeries("ai_crawler_hits", aiColor, null);
    }

    // Axis labels
    ctx.fillStyle = mutedColor;
    let first = fmtAxis(data[0].hour_ts);
    let last = data.length > 1 ? fmtAxis(data[data.length - 1].hour_ts) : "";
    if (data.length > 1 && !isDailyAxis && first === last) {
      const spanFmt =
        typeof Intl !== "undefined" && Intl.DateTimeFormat
          ? new Intl.DateTimeFormat(undefined, {
              month: "short",
              day: "numeric",
              hour: "2-digit",
              minute: "2-digit",
              hour12: false,
            })
          : null;
      if (spanFmt) {
        first = spanFmt.format(new Date(data[0].hour_ts * 1000));
        last = spanFmt.format(new Date(data[data.length - 1].hour_ts * 1000));
      }
    }
    ctx.fillText(first, pad.left, h - 6);
    if (data.length > 1) {
      const tw = ctx.measureText(last).width;
      ctx.fillText(last, w - pad.right - tw, h - 6);
    }

    // Hover crosshair + markers
    if (hoverIdx >= 0 && hoverIdx < data.length) {
      const x = xFor(hoverIdx);
      ctx.strokeStyle = mutedColor;
      ctx.setLineDash([3, 3]);
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(x, pad.top);
      ctx.lineTo(x, pad.top + ch);
      ctx.stroke();
      ctx.setLineDash([]);

      const markers = isSingle
        ? [["pageviews", primaryColor]]
        : [
            ["pageviews", primaryColor],
            ["ai_crawler_hits", aiColor],
          ];
      for (const [key, color] of markers) {
        const y = pad.top + ch - ((data[hoverIdx][key] || 0) / maxVal) * ch;
        ctx.beginPath();
        ctx.arc(x, y, 4.5, 0, Math.PI * 2);
        ctx.fillStyle = surfaceColor;
        ctx.fill();
        ctx.lineWidth = 2;
        ctx.strokeStyle = color;
        ctx.stroke();
      }
    }
  }

  renderMainChart = renderChart;
  renderChart(-1);
  window.addEventListener("resize", () => renderChart(-1));

  if (tooltip) {
    let activeIdx = -1;
    let srStatus = document.getElementById("chart-sr-status");
    if (!srStatus) {
      srStatus = document.createElement("div");
      srStatus.id = "chart-sr-status";
      srStatus.className = "sr-only";
      srStatus.setAttribute("aria-live", "polite");
      tooltip.insertAdjacentElement("afterend", srStatus);
    }
    const showTooltipAt = (idx, announce) => {
      activeIdx = Math.max(0, Math.min(data.length - 1, idx));
      const pt = data[activeIdx];
      renderChart(activeIdx);

      const primaryLabel =
        canvas.dataset.primaryLabel ||
        (canvas.dataset.mode === "requests" ? "Requests" : "Verified pageviews");
      if (canvas.dataset.single === "true") {
        tooltip.innerHTML =
          `<div class="tt-time">${fmtTooltip(pt.hour_ts)}</div>` +
          `<div class="tt-row"><span>${primaryLabel}</span><strong>${(pt.pageviews || 0).toLocaleString()}</strong></div>`;
        if (announce) {
          srStatus.textContent = `${fmtTooltip(pt.hour_ts)}: ${primaryLabel} ${(pt.pageviews || 0).toLocaleString()}`;
        }
      } else {
        tooltip.innerHTML =
          `<div class="tt-time">${fmtTooltip(pt.hour_ts)}</div>` +
          `<div class="tt-row"><span>${primaryLabel}</span><strong>${(pt.pageviews || 0).toLocaleString()}</strong></div>` +
          `<div class="tt-row"><span>AI requests</span><strong>${(pt.ai_crawler_hits || 0).toLocaleString()}</strong></div>` +
          `<div class="tt-row"><span>Automated requests</span><strong>${(pt.bot_hits || 0).toLocaleString()}</strong></div>`;
        if (announce) {
          srStatus.textContent = `${fmtTooltip(pt.hour_ts)}: ${primaryLabel} ${(pt.pageviews || 0).toLocaleString()}, AI requests ${(pt.ai_crawler_hits || 0).toLocaleString()}`;
        }
      }
      tooltip.classList.add("visible");

      const x = xFor(activeIdx);
      const ttW = tooltip.offsetWidth || 180;
      const left = x + ttW + 20 > geometry.w ? Math.max(8, x - ttW - 14) : x + 14;
      tooltip.style.left = `${left}px`;
    };

    const hideTooltip = () => {
      activeIdx = -1;
      tooltip.classList.remove("visible");
      renderChart(-1);
    };

    const handlePointer = (clientX) => {
      const rect = canvas.getBoundingClientRect();
      const relX = clientX - rect.left;
      const ratio =
        data.length === 1
          ? 0
          : Math.max(0, Math.min(1, (relX - geometry.pad.left) / Math.max(1, geometry.cw)));
      showTooltipAt(Math.round(ratio * (data.length - 1)), false);
    };

    canvas.addEventListener("mousemove", (e) => handlePointer(e.clientX));
    canvas.addEventListener("pointerdown", (e) => handlePointer(e.clientX));

    canvas.addEventListener("mouseleave", hideTooltip);

    canvas.addEventListener("focus", () => {
      if (activeIdx < 0) showTooltipAt(data.length - 1, true);
    });

    canvas.addEventListener("blur", hideTooltip);

    canvas.addEventListener("keydown", (e) => {
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        showTooltipAt(activeIdx <= 0 ? 0 : activeIdx - 1, true);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        showTooltipAt(activeIdx < 0 ? 0 : Math.min(data.length - 1, activeIdx + 1), true);
      } else if (e.key === "Home") {
        e.preventDefault();
        showTooltipAt(0, true);
      } else if (e.key === "End") {
        e.preventDefault();
        showTooltipAt(data.length - 1, true);
      } else if (e.key === "Escape") {
        hideTooltip();
      }
    });
  }

  const readers = document.querySelectorAll("[data-reader]");
  if (readers.length) {
    const legend = document.getElementById("chart-legend");
    const original = [...legend.childNodes];
    const single = canvas.dataset.single === "true";
    const roles = new Map(JSON.parse(canvas.dataset.roles).map(row => [row.hour_ts, row]));
    const labels = {people: canvas.dataset.mode === "requests" ? "Unverified requests" : "Pageviews",
      assistants: "Assistant fetches", crawlers: "Crawler requests"};
    readers.forEach(button => button.addEventListener("click", () => {
      const selected = button.getAttribute("aria-pressed") === "true" ? null : button.dataset.reader;
      readers.forEach(b => b.setAttribute("aria-pressed", String(b.dataset.reader === selected)));
      canvas.dataset.single = String(single || !!selected);
      canvas.dataset.tone = selected === "assistants" ? "assistant" : selected === "crawlers" ? "ai" : "";
      canvas.dataset.primaryLabel = labels[selected] || "";
      if (selected) legend.replaceChildren(labels[selected]);
      else legend.replaceChildren(...original);
      const series = !selected || selected === "people" ? overviewSeries : overviewSeries.map(pt => ({
        hour_ts: pt.hour_ts, pageviews: roles.get(pt.hour_ts)?.[selected] || 0
      }));
      data = densifySeries(series, chartHours);
      tooltip?.classList.remove("visible");
      renderChart(-1);
    }));
  }
})();
