#!/usr/bin/env python3
# Regenerate the built-in presets: python3 assets/themes/gen_presets.py assets/themes
# Generates assets/themes/*.toml for DBreak. Colour values of third-party
# palettes are copied as data (Catppuccin, Dracula, Solarized: MIT). Text roles
# that miss WCAG AA on their background are nudged and the change is noted.
import sys, os
OUT = sys.argv[1]

def h2rgb(h):
    h = h.lstrip('#'); return tuple(int(h[i:i+2], 16) for i in (0, 2, 4))
def rgb2h(c): return '#%02X%02X%02X' % c
def lum(c):
    def ch(v):
        v /= 255
        return v/12.92 if v <= 0.03928 else ((v+0.055)/1.055)**2.4
    r, g, b = c; return 0.2126*ch(r)+0.7152*ch(g)+0.0722*ch(b)
def contrast(a, b):
    la, lb = lum(h2rgb(a)), lum(h2rgb(b))
    hi, lo = max(la, lb), min(la, lb); return (hi+0.05)/(lo+0.05)
def mix(a, b, t):
    a, b = h2rgb(a), h2rgb(b)
    return rgb2h(tuple(round(a[i]+(b[i]-a[i])*t) for i in range(3)))

UI = ["bg","surface","surface2","surface3","border","border_strong","text","text_dim","text_faint","placeholder",
      "accent","on_accent","accent_text","focus_ring","yolk","yolk_text","danger","on_danger","success","info",
      "stripe","row_selected","selection_inactive","text_selection","cell_modified","row_inserted",
      "row_deleted","danger_bg","info_bg","warning_bg","prod_tint","overlay",
      "chart_1","chart_2","chart_3","chart_4","chart_5","chart_6"]
SYN = ["keyword","string","number","comment","operator","identifier","function","type","parameter","error"]
GRID = ["null","number","bool_true","bool_false","fk","default"]

TEXT_UI = ["text","text_dim","text_faint","accent_text","yolk_text","danger","success","info"]

def fix(t, notes):
    """Nudge text colours toward `text` until they read at 4.6:1 on bg and surface."""
    ui, syn, grid = t['ui'], t['syntax'], t['grid']
    bgs = [ui['bg'], ui['surface']]
    def ensure(sec, k, target, against, need=4.52):
        c = sec[k]; orig = c
        tt = 0.0
        while min(contrast(c, b) for b in against) < need and tt < 1.0:
            tt += 0.02; c = mix(orig, target, tt)
        if c != orig:
            notes.append(f"{k} {orig} -> {c} (AA)")
            sec[k] = c
    ext = '#FFFFFF' if lum(h2rgb(ui['bg'])) < 0.2 else '#000000'
    ensure(ui, "text", ext, bgs + [ui['surface2']])
    for k in ["text_dim","text_faint"]:
        ensure(ui, k, ext, bgs)
    for k in ["accent_text","yolk_text","danger","success","info"]:
        ensure(ui, k, ext, [ui['bg']])
    ensure(ui, 'on_accent', '#000000' if lum(h2rgb(ui['accent'])) > 0.2 else '#FFFFFF', [ui['accent']])
    # Text on a danger fill: white or the darker of bg / text, whichever reads
    # better (the same rule as theme::on_fill for files without on_danger).
    if 'on_danger' not in ui:
        dark = ui['bg'] if lum(h2rgb(ui['bg'])) < lum(h2rgb(ui['text'])) else ui['text']
        ui['on_danger'] = '#FFFFFF' if contrast('#FFFFFF', ui['danger']) >= contrast(dark, ui['danger']) else dark
    for k in SYN:
        ensure(syn, k, ext, [ui['bg']])
    for k in GRID:
        ensure(grid, k, ext, [ui['bg']])
    ensure(ui, 'border_strong', ext, [ui['bg']], 3.02)
    ensure(ui, 'focus_ring', ext, [ui['bg'], ui['surface']], 3.02)
    t['terminal']['fg'] = t['terminal']['fg']
    ensure(t['terminal'], 'fg', ext, [t['terminal']['bg']])

def placeholder(ui, hc):
    """X14: text_faint moved toward bg in 2 % steps while it keeps 3.1:1
    (4.5:1 in high-contrast themes) on bg / surface / surface2. Same integer
    mixing and rounding as theme::derive_placeholder in dbreak-ui."""
    need = 4.5 if hc else 3.1
    a, b = h2rgb(ui['text_faint']), h2rgb(ui['bg'])
    grounds = [ui['bg'], ui['surface'], ui['surface2']]
    best = rgb2h(a)
    for k in range(1, 51):
        c = rgb2h(tuple((2*(a[i]*50 + (b[i]-a[i])*k) + 50)//100 for i in range(3)))
        if min(contrast(c, g) for g in grounds) >= need: best = c
        else: break
    return best

def a(h, alpha): return h.upper() + '%02X' % alpha

def write(tid, t, notes):
    L = []
    L.append(f"# DBreak theme: {t['name']}")
    for n in t.get('header', []): L.append('# ' + n)
    if notes:
        L.append('# Adjusted from the original palette to pass WCAG AA in DBreak:')
        for n in notes: L.append('#   ' + n)
    L.append(f'name = "{t["name"]}"')
    L.append(f'kind = "{t["kind"]}"')
    if t.get('hc'): L.append('high_contrast = true')
    L.append(f'author = "{t["author"]}"')
    L.append(f'license = "{t["license"]}"')
    L.append('')
    for sec, keys in (('ui', UI), ('syntax', SYN), ('grid', GRID)):
        L.append(f'[{sec}]')
        for k in keys: L.append(f'{k} = "{t[sec][k].upper()}"')
        L.append('')
    L.append('[terminal]')
    an = t['terminal']['ansi']
    L.append('ansi = [')
    L.append('    ' + ', '.join(f'"{c.upper()}"' for c in an[:8]) + ',')
    L.append('    ' + ', '.join(f'"{c.upper()}"' for c in an[8:]) + ',')
    L.append(']')
    for k in ('fg','bg','cursor','selection'): L.append(f'{k} = "{t["terminal"][k].upper()}"')
    with open(os.path.join(OUT, tid + '.toml'), 'w') as f: f.write('\n'.join(L) + '\n')

themes = {}

themes['dbreak-dark'] = dict(name='DBreak Dark', kind='dark', author='DBreak', license='MIT OR Apache-2.0',
 ui=dict(bg='#0F1117',surface='#161922',surface2='#1E2230',surface3='#2A2F3E',border='#2A2F3E',border_strong='#5C6478',
   text='#E6E8EF',text_dim='#9AA1B2',text_faint='#7A8296',accent='#A6E6D9',on_accent='#0F1117',accent_text='#A6E6D9',
   focus_ring='#A6E6D9',yolk='#FFC800',yolk_text='#FFD54A',danger='#F26D6D',success='#5FD49A',info='#6DA8F2',
   stripe=a('#FFFFFF',6),row_selected=a('#A6E6D9',22),selection_inactive=a('#9AA1B2',20),text_selection=a('#A6E6D9',60),
   cell_modified=a('#FFC800',30),row_inserted=a('#5FD49A',34),row_deleted=a('#F26D6D',38),danger_bg=a('#F26D6D',30),
   info_bg=a('#6DA8F2',30),warning_bg=a('#FFC800',30),prod_tint=a('#F26D6D',18),overlay=a('#000000',110),
   chart_1='#A6E6D9',chart_2='#FFC800',chart_3='#C792EA',chart_4='#A6E6A0',chart_5='#F5B97A',chart_6='#6DA8F2'),
 syntax=dict(keyword='#C792EA',string='#A6E6A0',number='#F5B97A',comment='#7A8296',operator='#9AA1B2',identifier='#E6E8EF',
   function='#82AAFF',type='#7FD6C8',parameter='#FFD54A',error='#F26D6D'),
 grid=dict(null='#7A8296',number='#E6E8EF',bool_true='#A6E6D9',bool_false='#7A8296',fk='#A6E6D9',default='#A6E6D9'),
 terminal=dict(ansi=['#2A2F3E','#F26D6D','#5FD49A','#FFC800','#6FA8FF','#D69BFF','#7FD6C8','#C9CDD8',
   '#626A7D','#FF8F8F','#8BE8B8','#FFD54A','#9CC3FF','#E6BCFF','#A6E6D9','#FFFFFF'],fg='#E6E8EF',bg='#0F1117',cursor='#A6E6D9',selection=a('#A6E6D9',60)))

themes['dbreak-light'] = dict(name='DBreak Light', kind='light', author='DBreak', license='MIT OR Apache-2.0',
 ui=dict(bg='#FBFBFC',surface='#F1F2F5',surface2='#E7E9EE',surface3='#DCDFE6',border='#D6D9E0',border_strong='#878E9C',
   text='#1B1E27',text_dim='#585F6E',text_faint='#646A77',accent='#A6E6D9',on_accent='#0F1117',accent_text='#0F7A69',
   focus_ring='#0F7A69',yolk='#FFC800',yolk_text='#9A6B00',danger='#C23B3B',success='#1B7F4C',info='#2563C9',
   stripe=a('#0F1117',7),row_selected=a('#14806F',22),selection_inactive=a('#585F6E',20),text_selection=a('#14806F',50),
   cell_modified=a('#FFC800',70),row_inserted=a('#1E9E5E',40),row_deleted=a('#D64545',40),danger_bg=a('#D64545',26),
   info_bg=a('#2563C9',26),warning_bg=a('#FFC800',51),prod_tint=a('#D64545',15),overlay=a('#000000',70),
   chart_1='#0F7A69',chart_2='#9A6B00',chart_3='#8A2BB0',chart_4='#23803A',chart_5='#A0560F',chart_6='#2563C9'),
 syntax=dict(keyword='#8A2BB0',string='#23803A',number='#A0560F',comment='#6B7280',operator='#585F6E',identifier='#1B1E27',
   function='#1F5FBF',type='#0F6E7A',parameter='#9A6B00',error='#C23B3B'),
 grid=dict(null='#646A77',number='#1B1E27',bool_true='#0F7A69',bool_false='#646A77',fk='#0F7A69',default='#0F7A69'),
 terminal=dict(ansi=['#1F2330','#C62F2F','#1E8A4C','#946800','#1F5FBF','#8E3BB5','#12807A','#7C8293',
   '#5A6070','#E04848','#2AA162','#B58400','#3A7BE0','#A855D0','#1A9E95','#A7ACB8'],fg='#1B1E27',bg='#FBFBFC',cursor='#0F7A69',selection=a('#14806F',50)))

themes['high-contrast-dark'] = dict(name='High Contrast Dark', kind='dark', hc=True, author='DBreak', license='MIT OR Apache-2.0',
 ui=dict(bg='#000000',surface='#0A0A0A',surface2='#161616',surface3='#2A2A2A',border='#8A93A8',border_strong='#C0C6D4',
   text='#FFFFFF',text_dim='#E6E6E6',text_faint='#CFCFCF',accent='#FFD54A',on_accent='#000000',accent_text='#FFD54A',
   focus_ring='#FFD54A',yolk='#FFD54A',yolk_text='#FFE58A',danger='#FF8080',success='#6CF0A8',info='#8CC4FF',
   stripe=a('#FFFFFF',0),row_selected=a('#FFD54A',60),selection_inactive=a('#FFFFFF',40),text_selection=a('#FFD54A',90),
   cell_modified=a('#FFD54A',60),row_inserted=a('#6CF0A8',60),row_deleted=a('#FF8080',70),danger_bg=a('#FF8080',60),
   info_bg=a('#8CC4FF',50),warning_bg=a('#FFD54A',50),prod_tint=a('#FF8080',26),overlay=a('#000000',160),
   chart_1='#FFD54A',chart_2='#8CC4FF',chart_3='#FF9EF0',chart_4='#6CF0A8',chart_5='#FFB070',chart_6='#FFFFFF'),
 syntax=dict(keyword='#FF9EF0',string='#9CFF9C',number='#FFC07A',comment='#CFCFCF',operator='#FFFFFF',identifier='#FFFFFF',
   function='#8CC4FF',type='#7FFFE0',parameter='#FFE58A',error='#FF8080'),
 grid=dict(null='#CFCFCF',number='#FFFFFF',bool_true='#FFD54A',bool_false='#CFCFCF',fk='#8CC4FF',default='#FFD54A'),
 terminal=dict(ansi=['#3A3A3A','#FF8080','#6CF0A8','#FFE58A','#8CC4FF','#FF9EF0','#7FFFE0','#E6E6E6',
   '#8A8A8A','#FFA0A0','#9CFFC4','#FFF0B0','#B0D8FF','#FFC4F6','#B0FFF0','#FFFFFF'],fg='#FFFFFF',bg='#000000',cursor='#FFD54A',selection=a('#FFD54A',90)))

themes['high-contrast-light'] = dict(name='High Contrast Light', kind='light', hc=True, author='DBreak', license='MIT OR Apache-2.0',
 ui=dict(bg='#FFFFFF',surface='#F7F7F7',surface2='#EDEDED',surface3='#DADADA',border='#5A5F6B',border_strong='#2E323B',
   text='#000000',text_dim='#1F1F1F',text_faint='#3A3A3A',accent='#0047B3',on_accent='#FFFFFF',accent_text='#0047B3',
   focus_ring='#B35C00',yolk='#8A5A00',yolk_text='#6E4700',danger='#A80000',success='#005C2E',info='#0047B3',
   stripe=a('#000000',0),row_selected=a('#0047B3',50),selection_inactive=a('#000000',30),text_selection=a('#0047B3',70),
   cell_modified=a('#FFC800',110),row_inserted=a('#00A050',60),row_deleted=a('#D00000',60),danger_bg=a('#D00000',40),
   info_bg=a('#0047B3',36),warning_bg=a('#FFC800',90),prod_tint=a('#D00000',20),overlay=a('#000000',110),
   chart_1='#0047B3',chart_2='#B35C00',chart_3='#7A1FA2',chart_4='#005C2E',chart_5='#A80000',chart_6='#000000'),
 syntax=dict(keyword='#7A1FA2',string='#005C2E',number='#8A3B00',comment='#3A3A3A',operator='#000000',identifier='#000000',
   function='#0047B3',type='#005A66',parameter='#6E4700',error='#A80000'),
 grid=dict(null='#3A3A3A',number='#000000',bool_true='#0047B3',bool_false='#3A3A3A',fk='#0047B3',default='#0047B3'),
 terminal=dict(ansi=['#000000','#A80000','#005C2E','#6E4700','#0047B3','#7A1FA2','#005A66','#3A3A3A',
   '#1F1F1F','#C00000','#007A3D','#8A5A00','#0058DB','#9A2BC8','#007A88','#5A5A5A'],fg='#000000',bg='#FFFFFF',cursor='#0047B3',selection=a('#0047B3',70)))

def from_named(name, kind, c, header, author, license):
    """Map a named palette (catppuccin-like keys) onto DBreak roles."""
    dark = kind == 'dark'
    return dict(name=name, kind=kind, author=author, license=license, header=header,
     ui=dict(bg=c['base'],surface=c['mantle'],surface2=c['surface0'],surface3=c['surface1'],border=c['surface0'] if dark else c['surface1'],
       border_strong=c['overlay0'],text=c['text'],text_dim=c['subtext1'],text_faint=c['subtext0'],accent=c['accent'],
       on_accent=c['base'] if dark else c['base'],accent_text=c['accent'],focus_ring=c['accent'],yolk=c['yellow'],yolk_text=c['yellow'],
       danger=c['red'],success=c['green'],info=c['blue'],stripe=a(c['text'],6 if dark else 8),row_selected=a(c['accent'],40),
       selection_inactive=a(c['overlay2'],30),text_selection=a(c['overlay2'],70),cell_modified=a(c['yellow'],40 if dark else 70),
       row_inserted=a(c['green'],40),row_deleted=a(c['red'],46),danger_bg=a(c['red'],34),info_bg=a(c['blue'],34),warning_bg=a(c['yellow'],40),
       prod_tint=a(c['red'],18),overlay=a(c['crust'],140 if dark else 90),
       chart_1=c['accent'],chart_2=c['yellow'],chart_3=c['mauve'],chart_4=c['green'],chart_5=c['peach'],chart_6=c['blue']),
     syntax=dict(keyword=c['mauve'],string=c['green'],number=c['peach'],comment=c['comment'],operator=c['sky'],identifier=c['text'],
       function=c['blue'],type=c['yellow'],parameter=c['maroon'],error=c['red']),
     grid=dict(null=c['comment'],number=c['text'],bool_true=c['accent'],bool_false=c['subtext0'],fk=c['accent'],default=c['accent']),
     terminal=dict(ansi=c['ansi'],fg=c['text'],bg=c['base'],cursor=c['rosewater'],selection=a(c['overlay2'],70)))

CAT_HDR = ['Colours from Catppuccin (https://github.com/catppuccin/catppuccin), MIT licence,',
           'copyright (c) 2021 Catppuccin. Copied as data and mapped onto DBreak roles.']
cat = {
 'latte': dict(rosewater='#dc8a78',flamingo='#dd7878',pink='#ea76cb',mauve='#8839ef',red='#d20f39',maroon='#e64553',peach='#fe640b',yellow='#df8e1d',green='#40a02b',teal='#179299',sky='#04a5e5',sapphire='#209fb5',blue='#1e66f5',lavender='#7287fd',text='#4c4f69',subtext1='#5c5f77',subtext0='#6c6f85',overlay2='#7c7f93',overlay1='#8c8fa1',overlay0='#9ca0b0',surface2='#acb0be',surface1='#bcc0cc',surface0='#ccd0da',base='#eff1f5',mantle='#e6e9ef',crust='#dce0e8'),
 'frappe': dict(rosewater='#f2d5cf',flamingo='#eebebe',pink='#f4b8e4',mauve='#ca9ee6',red='#e78284',maroon='#ea999c',peach='#ef9f76',yellow='#e5c890',green='#a6d189',teal='#81c8be',sky='#99d1db',sapphire='#85c1dc',blue='#8caaee',lavender='#babbf1',text='#c6d0f5',subtext1='#b5bfe2',subtext0='#a5adce',overlay2='#949cbb',overlay1='#838ba7',overlay0='#737994',surface2='#626880',surface1='#51576d',surface0='#414559',base='#303446',mantle='#292c3c',crust='#232634'),
 'macchiato': dict(rosewater='#f4dbd6',flamingo='#f0c6c6',pink='#f5bde6',mauve='#c6a0f6',red='#ed8796',maroon='#ee99a0',peach='#f5a97f',yellow='#eed49f',green='#a6da95',teal='#8bd5ca',sky='#91d7e3',sapphire='#7dc4e4',blue='#8aadf4',lavender='#b7bdf8',text='#cad3f5',subtext1='#b8c0e0',subtext0='#a5adcb',overlay2='#939ab7',overlay1='#8087a2',overlay0='#6e738d',surface2='#5b6078',surface1='#494d64',surface0='#363a4f',base='#24273a',mantle='#1e2030',crust='#181926'),
 'mocha': dict(rosewater='#f5e0dc',flamingo='#f2cdcd',pink='#f5c2e7',mauve='#cba6f7',red='#f38ba8',maroon='#eba0ac',peach='#fab387',yellow='#f9e2af',green='#a6e3a1',teal='#94e2d5',sky='#89dceb',sapphire='#74c7ec',blue='#89b4fa',lavender='#b4befe',text='#cdd6f4',subtext1='#bac2de',subtext0='#a6adc8',overlay2='#9399b2',overlay1='#7f849c',overlay0='#6c7086',surface2='#585b70',surface1='#45475a',surface0='#313244',base='#1e1e2e',mantle='#181825',crust='#11111b'),
}
for flav, label in (('latte','Latte'),('frappe','Frappé'),('macchiato','Macchiato'),('mocha','Mocha')):
    c = dict(cat[flav]); dark = flav != 'latte'
    c['accent'] = c['teal'] if dark else c['teal']
    c['comment'] = c['overlay2']
    if dark:
        c['ansi'] = [c['surface1'],c['red'],c['green'],c['yellow'],c['blue'],c['pink'],c['teal'],c['subtext1'],
                     c['surface2'],c['red'],c['green'],c['yellow'],c['blue'],c['pink'],c['teal'],c['subtext0']]
    else:
        c['ansi'] = [c['subtext1'],c['red'],c['green'],c['yellow'],c['blue'],c['pink'],c['teal'],c['surface2'],
                     c['subtext0'],c['red'],c['green'],c['yellow'],c['blue'],c['pink'],c['teal'],c['surface1']]
    t = from_named(f'Catppuccin {label}', 'dark' if dark else 'light', c, CAT_HDR, 'Catppuccin (palette), DBreak (mapping)', 'MIT')
    if not dark:
        t['ui']['on_accent'] = '#FFFFFF'
    themes[f'catppuccin-{flav}'] = t

DRA_HDR = ['Colours from Dracula (https://draculatheme.com, https://github.com/dracula/dracula-theme),',
           'MIT licence, copyright (c) 2016 Dracula Theme. Copied as data and mapped onto DBreak roles.']
d = dict(base='#282a36',mantle='#21222c',crust='#191a21',surface0='#343746',surface1='#44475a',overlay0='#6272a4',overlay2='#6272a4',
  text='#f8f8f2',subtext1='#e2e2dc',subtext0='#bfbfb8',accent='#bd93f9',yellow='#f1fa8c',red='#ff5555',green='#50fa7b',blue='#8be9fd',
  mauve='#ff79c6',peach='#ffb86c',sky='#ff79c6',maroon='#ffb86c',comment='#6272a4',rosewater='#f8f8f2',
  ansi=['#21222c','#ff5555','#50fa7b','#f1fa8c','#bd93f9','#ff79c6','#8be9fd','#f8f8f2','#6272a4','#ff6e6e','#69ff94','#ffffa5','#d6acff','#ff92df','#a4ffff','#ffffff'])
t = from_named('Dracula', 'dark', d, DRA_HDR, 'Dracula Theme (palette), DBreak (mapping)', 'MIT')
t['syntax'].update(keyword='#ff79c6', function='#50fa7b', type='#8be9fd', string='#f1fa8c', number='#bd93f9', operator='#ff79c6', parameter='#ffb86c')
t['ui']['border'] = '#44475a'
themes['dracula'] = t

SOL_HDR = ['Colours from Solarized by Ethan Schoonover (https://ethanschoonover.com/solarized),',
           'MIT licence, copyright (c) 2011 Ethan Schoonover. Copied as data and mapped onto DBreak roles.']
S = dict(base03='#002b36',base02='#073642',base01='#586e75',base00='#657b83',base0='#839496',base1='#93a1a1',base2='#eee8d5',base3='#fdf6e3',
         yellow='#b58900',orange='#cb4b16',red='#dc322f',magenta='#d33682',violet='#6c71c4',blue='#268bd2',cyan='#2aa198',green='#859900')
sol_ansi = [S['base02'],S['red'],S['green'],S['yellow'],S['blue'],S['magenta'],S['cyan'],S['base2'],
            S['base03'],S['orange'],S['base01'],S['base00'],S['base0'],S['violet'],S['base1'],S['base3']]
for kind in ('dark','light'):
    dark = kind == 'dark'
    bg, sf, s2 = (S['base03'], '#00252F', S['base02']) if dark else (S['base3'], S['base2'], '#E4DDC8')
    fg = S['base0'] if dark else S['base00']
    c = dict(base=bg,mantle=sf,crust='#001E26' if dark else '#E0D9C3',surface0=s2,surface1='#0D4250' if dark else '#D9D2BC',
       overlay0=S['base01'] if dark else S['base1'],overlay2=S['base01'] if dark else S['base1'],text=fg,
       subtext1=S['base1'] if dark else S['base01'],subtext0=S['base01'] if dark else S['base1'],accent=S['cyan'],
       yellow=S['yellow'],red=S['red'],green=S['green'],blue=S['blue'],mauve=S['magenta'],peach=S['orange'],sky=S['violet'],
       maroon=S['orange'],comment=S['base01'] if dark else S['base1'],rosewater=fg,ansi=sol_ansi)
    t = from_named(f'Solarized {kind.capitalize()}', kind, c, SOL_HDR, 'Ethan Schoonover (palette), DBreak (mapping)', 'MIT')
    t['syntax'].update(keyword=S['green'], string=S['cyan'], number=S['magenta'], function=S['blue'], type=S['yellow'], operator=fg, parameter=S['orange'])
    t['terminal']['fg'] = fg
    t['ui']['on_accent'] = S['base3'] if not dark else S['base03']
    themes[f'solarized-{kind}'] = t

os.makedirs(OUT, exist_ok=True)
for tid, t in themes.items():
    notes = []
    if not tid.startswith('dbreak') and not tid.startswith('high'):
        fix(t, notes)
    else:
        chk = []
        fix(t, chk)
        if chk: print('WARN own theme adjusted', tid, chk)
    if 'placeholder' not in t['ui']:
        t['ui']['placeholder'] = placeholder(t['ui'], t.get('hc'))
    write(tid, t, notes)
    print(tid, len(notes), 'adjustments')
