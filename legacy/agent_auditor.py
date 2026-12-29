#!/usr/bin/env python3
"""Agent Auditor: inventory and conservative updates for Claude, Codex, OpenCode.
Python 3.10+; stdlib only. Never reads credential values into the report.
"""
import argparse
import datetime as dt
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

HOME = Path.home()
AGENTS = ('claude', 'codex', 'opencode')
ROOTS = {
    'claude': [HOME/'.claude/skills'],
    'codex': [HOME/'.codex/skills', HOME/'.agents/skills'],
    'opencode': [HOME/'.config/opencode/skills', HOME/'.agents/skills', HOME/'.claude/skills', HOME/'.codex/skills'],
}
DANGER = re.compile(r'(token|secret|password|api[_-]?key|authorization|credential)', re.I)

def cmd(args, timeout=20, cwd=None):
    try:
        p = subprocess.run(args, capture_output=True, text=True, timeout=timeout, cwd=cwd, stdin=subprocess.DEVNULL)
        return {'ok': p.returncode == 0, 'code': p.returncode, 'out': (p.stdout or '')[:60000], 'err': (p.stderr or '')[:3000]}
    except (FileNotFoundError, subprocess.TimeoutExpired, OSError) as e:
        return {'ok': False, 'code': None, 'out': '', 'err': type(e).__name__}

def clean(s):
    s = re.sub(r'https?://[^\s]+', lambda m: re.sub(r'([?&](?:token|key|secret|auth|signature|code)\s*=)[^&#\s]+', r'\1[REDACTED]', m.group()), s, flags=re.I)
    s = re.sub(r'(Bearer\s+)\S+', r'\1[REDACTED]', s, flags=re.I)
    return s

def shell_result(argv):
    if not shutil.which(argv[0]):
        return 'no disponible'
    r = cmd(argv, timeout=35)
    return clean((r['out'] or r['err']).strip())[:12000]

def git_root(path):
    r = cmd(['git','-C',str(path),'rev-parse','--show-toplevel'])
    if not r['ok']: return None
    root = Path(r['out'].strip()).resolve()
    # Only consider a repo explicitly located inside a managed skill tree.
    return root if root == path.resolve() or root in path.resolve().parents else None

def skill_source(path):
    # Require the skill folder to contain .git itself, or the repo is a direct
    # parent and situated under a skills directory, not the user's whole workspace.
    loc = path.parent
    if (path/'.git').exists(): return path
    if (loc/'.git').exists() and loc.name not in ('.claude', '.codex', '.agents', 'opencode'): return loc
    return None

def git_status(root):
    dirty = bool(cmd(['git','-C',str(root),'status','--porcelain'])['out'].strip())
    branch = cmd(['git','-C',str(root),'symbolic-ref','--short','HEAD'])['out'].strip()
    remote = cmd(['git','-C',str(root),'remote','get-url','origin'])['out'].strip()
    upstream = cmd(['git','-C',str(root),'rev-parse','--abbrev-ref','--symbolic-full-name','@{upstream}'])['out'].strip()
    return {'dirty':dirty, 'branch':branch, 'has_origin':bool(remote), 'upstream':upstream}

def skill_items():
    seen = {}
    for agent, roots in ROOTS.items():
        for root in roots:
            if not root.is_dir(): continue
            for file in root.glob('**/SKILL.md'):
                if len(file.relative_to(root).parts) > 8: continue
                path = file.parent.resolve()
                key = str(path)
                if key not in seen:
                    source = skill_source(path)
                    git = git_status(source) if source else None
                    managed = ('/synced/' in key or '/plugins/' in key)
                    kind = 'sincronizada' if managed else ('git' if git else 'manual/skills-cli')
                    seen[key] = {'name':path.name, 'kind':'skill', 'path':key,'agents':[], 'source':kind,
                                 'git':git, 'git_root':str(source) if source else None,
                                 'action': 'git-ff' if git and not git['dirty'] and git['upstream'] else 'review'}
                if agent not in seen[key]['agents']: seen[key]['agents'].append(agent)
    return list(seen.values())

def parse_claude_plugins(s):
    plugins = []
    cur = None
    for line in s.splitlines():
        m = re.search(r'^\s*[•*-]\s+([^\s]+@[^\s]+)\s*$', line)
        if m and 'http' not in m.group(1):
            if cur: plugins.append(cur)
            cur={'name':m.group(1), 'version':'?', 'scope':'?', 'status':'?', 'kind':'plugin', 'agent':'claude'}
        if cur:
            m = re.search(r'^\s*Version:\s*(.*)', line)
            if m: cur['version']=m.group(1).strip()
            m = re.search(r'^\s*Scope:\s*(.*)', line)
            if m: cur['scope']=m.group(1).strip()
            m = re.search(r'^\s*Status:\s*(.*)', line)
            if m: cur['status']=m.group(1).strip()
    if cur: plugins.append(cur)
    for p in plugins:
        p['action']='review' if p['scope'] in ('local','?') else 'claude-plugin'
    return plugins

def parse_mcp(agent, s):
    items=[]
    for line in s.splitlines():
        line=line.strip()
        # Claude typical: name: command - ✔ Connected
        if not line or line.startswith(('Checking','Name','---')): continue
        if agent=='claude':
            m=re.match(r'([^:]+):\s*(.*?)\s+-\s+(.+)$',line)
            if not m: continue
            name, desc, status=m.groups()
        else:
            # Other providers have less stable text formats; retain unparsed entry
            if not re.search(r'\bmcp\b|\bconnected\b|https?://|\bnpx\b|\buvx\b',line,re.I): continue
            name=line.split(':',1)[0][:70]
            desc=line[:280]
            status='sin verificar'
        if re.search(r'(token|secret|password|authorization|api[_-]?key)\s*[=:]',desc,re.I): desc='[configuración redactada]'
        typ='remoto' if re.search(r'https?://',desc) else ('npx' if re.search(r'\bnpx\b',desc) else ('uvx' if re.search(r'\buvx\b',desc) else 'local'))
        items.append({'kind':'mcp','agent':agent,'name':name,'transport':typ,'status':status, 'description':clean(desc)[:220], 'action':'review'})
    return items

def npm_info():
    if not shutil.which('npm'): return {}, {}
    installed=cmd(['npm','ls','-g','--depth=0','--json'], timeout=30)
    outdated=cmd(['npm','outdated','-g','--json'], timeout=35)
    def j(r):
        try:return json.loads(r['out'])
        except Exception:return {}
    return j(installed).get('dependencies',{}), j(outdated)

def scan(project=None, online=True):
    result={'generated':dt.datetime.now().astimezone().isoformat(), 'project':str(project) if project else None,
            'agents':{}, 'skills':skill_items(), 'plugins':[], 'mcp':[], 'npm':[], 'checks':{}}
    for agent in AGENTS:
        result['agents'][agent]={'available':bool(shutil.which(agent)), 'version':shell_result([agent,'--version']) if shutil.which(agent) else 'no instalado'}
        if not shutil.which(agent): continue
        if agent=='claude':
            p=shell_result(['claude','plugin','list'])
            result['plugins'] += parse_claude_plugins(p)
            result['mcp'] += parse_mcp(agent,shell_result(['claude','mcp','list']))
            result['checks']['claude_marketplaces']=shell_result(['claude','plugin','marketplace','list'])[:4000]
        elif agent=='codex':
            result['checks']['codex_plugins']=shell_result(['codex','plugin','list'])[:6000]
            result['mcp'] += parse_mcp(agent,shell_result(['codex','mcp','list']))
        else:
            result['checks']['opencode_plugins']=shell_result(['opencode','plugin','list'])[:6000]
            result['checks']['opencode_updates']=shell_result(['opencode','plugin','check'])[:6000] if online else 'omitido'
            result['mcp'] += parse_mcp(agent,shell_result(['opencode','mcp','list']))
    installed,outdated=npm_info() if online else ({},{})
    for name,info in installed.items():
        old=info.get('version','?') if isinstance(info,dict) else '?'
        target=outdated.get(name,{}) if isinstance(outdated,dict) else {}
        related = bool(re.search(r'(claude-code|@openai/codex|opencode|omniroute|agentmemory|context7|serena|mcp)', name, re.I))
        result['npm'].append({'kind':'npm-global','name':name,'version':old,'wanted':target.get('wanted'), 'latest':target.get('latest'),
                              'action':'npm-update' if related and target.get('wanted') and target.get('wanted')!=old else ('review' if not related and target.get('wanted') else 'none')})
    if online and shutil.which('npx'):
        result['checks']['skills_check']=shell_result(['npx','--yes','skills','check'])[:8000]
    # Optional project-scoped discovery without browsing the entire project
    if project:
        for agent in AGENTS:
            for root in ([project/'.claude/skills'] if agent=='claude' else [project/'.agents/skills',project/'.codex/skills'] if agent=='codex' else [project/'.opencode/skills',project/'.agents/skills',project/'.claude/skills']):
                if root.is_dir():
                    for file in root.glob('**/SKILL.md'):
                        if len(file.relative_to(root).parts)>6:continue
                        path=str(file.parent.resolve())
                        existing=next((x for x in result['skills'] if x['path']==path),None)
                        if existing:
                            if agent not in existing['agents']:existing['agents'].append(agent)
                        else:
                            result['skills'].append({'kind':'skill','name':file.parent.name,'path':path,'agents':[agent],
                                                     'source':'proyecto','action':'review'})
    return result

def entries(report):
    arr=[]
    for e in report['skills']+report['plugins']+report['mcp']+report['npm']:
        x=dict(e); x['id']=str(len(arr)+1);arr.append(x)
    # Explicit managed aggregate operations (the CLI itself picks compatible items)
    if shutil.which('npx'):
        arr.append({'id':str(len(arr)+1),'kind':'batch','name':'Skills gestionadas por skills CLI (global)', 'action':'skills-global'})
    if shutil.which('opencode'):
        arr.append({'id':str(len(arr)+1),'kind':'batch','name':'Plugins actualizables de OpenCode', 'action':'opencode-update'})
    return arr

def advice(item):
    a=item['action']
    return {'git-ff':'Git: revisar remoto, fetch y merge --ff-only (si está limpio)',
            'claude-plugin':'Actualizar plugin via Claude, con confirmación',
            'npm-update':'npm update -g (versión compatible, no necesariamente latest)',
            'skills-global':'npx skills update -g (gestor interactivo/no interactivo)',
            'opencode-update':'opencode plugin update',
            'none':'Actualizado o sin actualización confirmada',
            'review':'Revisión manual: no se conoce una vía segura de actualización'}.get(a,'Revisión manual')

def markdown(report, arr):
    out=['# Auditoría de agentes',f"Fecha: {report['generated']}",'', '## CLI']
    for name, a in report['agents'].items():out.append(f"- {name}: {a['version']}")
    out += ['', '## Inventario', '| ID | Tipo | Componente | Agente | Estado / origen | Actualización |','|---:|---|---|---|---|---|']
    for e in arr:
        name=e['name'].replace('|','/')[:80]
        agent=', '.join(e.get('agents',[])) or e.get('agent','-')
        status=str(e.get('source',e.get('status', e.get('version','-')))).replace('|','/')[:90]
        out.append(f"| {e['id']} | {e['kind']} | {name} | {agent} | {status} | {advice(e)} |")
    out += ['', '## Comprobaciones de gestores']
    for key,value in report['checks'].items():
        out += ['',f'### {key}','```text',str(value).replace('```','[backticks]')[:6500],'```']
    out += ['', '> Las entradas `review` NO deben interpretarse como actualizadas: falta identificar su origen o comprobar la versión.',
            '> Los MCP remotos no se actualizan mediante git pull local. Los MCP con versiones fijadas deben revisarse antes de cambiar versiones.',
            '> Este informe no garantiza inventario de directorios fuera de las rutas estándar; use --project para revisar el repositorio de trabajo.']
    return '\n'.join(out)+'\n'

def execute(item, yes=False):
    a=item['action'];name=item['name']
    if a in ('none','review'):return {'ok':False,'message':'No existe actualización segura automática identificada'}
    if a=='npm-update':argv=['npm','update','-g',name]
    elif a=='claude-plugin':argv=['claude','plugin','update',name]
    elif a=='skills-global':argv=['npx','--yes','skills','update','-g','-y']
    elif a=='opencode-update':argv=['opencode','plugin','update']
    elif a=='git-ff':
        root=Path(item['git_root'])
        st=git_status(root)
        if st['dirty'] or not st['upstream'] or not st['branch']:return {'ok':False,'message':'Repositorio modificado, sin rama o sin upstream'}
        remote=st['upstream'].split('/')[0]
        r=cmd(['git','-C',str(root),'fetch',remote],timeout=90)
        if not r['ok']:return {'ok':False,'message':'Falló fetch: '+r['err'][:200]}
        r=cmd(['git','-C',str(root),'merge','--ff-only',st['upstream']],timeout=90)
        return {'ok':r['ok'],'message':(r['out'] or r['err'])[:500]}
    else:return {'ok':False,'message':'Acción desconocida'}
    r=cmd(argv,timeout=180)
    return {'ok':r['ok'],'message':(r['out'] or r['err'])[-700:]}

def main():
    p=argparse.ArgumentParser(description='Inventario y actualizaciones conservadoras Claude/Codex/OpenCode')
    p.add_argument('mode',nargs='?',choices=['audit','update'],default='audit')
    p.add_argument('--project',type=Path,help='Ruta de repositorio a incluir en inventario')
    p.add_argument('--offline',action='store_true',help='No consultar npm/skills remotos ni plugins check')
    p.add_argument('--all',action='store_true',help='Selecciona todas las acciones compatibles (requiere --apply)')
    p.add_argument('--ids',help='IDs separados por comas del informe del mismo momento')
    p.add_argument('--apply',action='store_true',help='Ejecutar actualizaciones (siempre requiere confirmación)')
    p.add_argument('--yes',action='store_true',help='Confirmación explícita para ejecución no interactiva')
    p.add_argument('--output',type=Path,default=Path.cwd()/'agent-auditor-report',help='Prefijo de salida')
    args=p.parse_args()
    project=args.project.resolve() if args.project else None
    report=scan(project,online=not args.offline)
    arr=entries(report)
    args.output.parent.mkdir(parents=True,exist_ok=True)
    js=args.output.with_suffix('.json');md=args.output.with_suffix('.md')
    js.write_text(json.dumps({'report':report,'entries':arr},indent=2,ensure_ascii=False),encoding='utf-8')
    md.write_text(markdown(report,arr),encoding='utf-8')
    print(f'Informe: {md}\nDatos: {js}\n')
    print(f"{len(report['skills'])} skills; {len(report['plugins'])} plugins Claude; {len(report['mcp'])} entradas MCP; {len(report['npm'])} paquetes npm globales")
    for e in arr:
        if e['action'] not in ('none','review'):
            print(f"[{e['id']}] {e['kind']} {e['name']} -> {advice(e)}")
    if args.mode!='update':return
    selected=[]
    if args.ids:
        wanted=set(x.strip() for x in args.ids.split(','))
        selected=[e for e in arr if e['id'] in wanted]
        if len(selected)!=len(wanted):p.error('Algún ID no existe en la auditoría actual')
    elif args.all:selected=[e for e in arr if e['action'] not in ('none','review')]
    elif sys.stdin.isatty():
        wanted=input('IDs para actualizar, separados por comas (ENTER cancela): ').strip()
        if wanted:selected=[e for e in arr if e['id'] in set(x.strip() for x in wanted.split(','))]
    if not selected:
        print('Ningún componente seleccionado.');return
    print('\nPlan de ejecución:')
    for e in selected:print(f" - [{e['id']}] {e['name']}: {advice(e)}")
    if not args.apply:
        print('\nSIMULACIÓN: nada modificado. Añade --apply para ejecutar.')
        return
    if not args.yes:
        if not sys.stdin.isatty():p.error('En modo no interactivo necesitas --yes')
        if input('Escribe ACTUALIZAR para ejecutar: ')!='ACTUALIZAR':
            print('Cancelado');return
    # Deduplicate identical git roots / batch jobs; avoid concurrent mutations.
    done=set();results=[]
    for e in selected:
        key=e.get('git_root') if e['action']=='git-ff' else (e['action'] if e['action'] in ('skills-global','opencode-update') else e['id'])
        if key in done:continue
        done.add(key)
        print(f"Actualizando: {e['name']}", flush=True)
        r=execute(e,yes=args.yes)
        results.append({'id':e['id'],'name':e['name'],**r})
        print(('OK' if r['ok'] else 'ERROR')+': '+r['message'][:300])
    logfile=args.output.with_name(args.output.name+'-update-results.json')
    logfile.write_text(json.dumps(results,indent=2,ensure_ascii=False),encoding='utf-8')
    print('Resultados:',logfile)
    if any(not x['ok'] for x in results):sys.exit(1)

if __name__=='__main__':main()
