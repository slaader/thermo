#!/usr/bin/env python3
"""Export the conversation mockup as an offline, standalone local document."""
from pathlib import Path

root = Path(__file__).resolve().parents[1]
fragment = (root / 'Design/thermo-monitor.fragment.html').read_text()
icons = (root / 'Design/lucide.js').read_text().replace('</script', '<\\/script')
header = '''<!doctype html>
<html lang="cs"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Thermo — klikací návrh</title>
<style>
:root{color-scheme:light dark}body{margin:0;padding:20px;background:light-dark(#eef0f4,#111216);color:light-dark(#20212a,#f5f5f8);font:14px/1.5 -apple-system,BlinkMacSystemFont,sans-serif}main{max-width:1120px;margin:auto}header{display:flex;align-items:center;gap:16px;flex-wrap:wrap;margin-bottom:16px}header h1{font-size:20px;font-weight:500;margin:0}header label{margin-left:auto}header select{font:inherit;padding:7px;border-radius:8px;background:light-dark(#fff,#25262c);color:inherit}header small{color:light-dark(#656575,#b6b6c1)}.tm-product{min-height:0!important}.viz-carousel>section[hidden]{display:none!important}button{cursor:pointer}
</style>
<main><header><div><h1>Thermo</h1><small>Lokální klikací návrh · modelová data · bez připojeného sběrače</small></div><label>Pohled <select id="design-view"><option value="Panel z menu">Panel z menu</option><option value="Připnuté widgety">Připnuté widgety</option></select></label></header>
'''
footer = '''
<script>
document.getElementById('design-view').addEventListener('change',function(){document.querySelectorAll('[data-variant]').forEach(el=>el.hidden=el.dataset.variant!==this.value);});
</script></main></html>'''
fallback = '''<script>
window.openai={widgetState:JSON.parse(localStorage.getItem('thermo-design-state')||'null'),setWidgetState:async function(state){this.widgetState=state;localStorage.setItem('thermo-design-state',JSON.stringify(state));}};
</script>'''
destination = root / 'Design/index.html'
destination.write_text(header + '<script>' + icons + '</script>' + fallback + fragment + footer)
print(destination)
