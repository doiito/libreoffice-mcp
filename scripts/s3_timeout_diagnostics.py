"""Read bounded, fixed-field observations of this fixture's own service only."""
from pathlib import Path
import re
import sqlite3

STATES = frozenset(('queued','running','succeeded','failed','cancelled','expired'))
STAGES = frozenset(('queued','starting','reading','computing','publishing','succeeded','failed','cancelled','expired'))


def snapshot(process, workspace=None):
    result = {'exit_code': process.returncode, 'service_running': process.returncode is None}
    pid = getattr(process, 'pid', None)
    if type(pid) is int and pid > 0:
        try:
            stat = Path('/proc', str(pid), 'stat').read_text().rsplit(')', 1)[1].split()
            result['process'] = {'state': stat[0] if stat[0] in 'RSDZTtXI' else 'unknown',
                                 'user_cpu_ticks': int(stat[11]), 'system_cpu_ticks': int(stat[12])}
            wait = Path('/proc', str(pid), 'wchan').read_text().strip()
            if re.fullmatch('[a-zA-Z_0-9]{1,64}', wait):
                result['process']['wait_channel'] = wait
        except (OSError, ValueError, IndexError):
            result['process_observation'] = 'unavailable'
    if workspace is not None:
        try:
            database = (Path(workspace)/'state/jobs.db').resolve().as_uri() + '?mode=ro'
            with sqlite3.connect(database, uri=True, timeout=0) as connection:
                rows = connection.execute('SELECT state,stage,COUNT(*) FROM jobs GROUP BY state,stage LIMIT 32').fetchall()
                states, stages = {}, {}
                for state, stage, count in rows:
                    state = state if state in STATES else 'unknown'
                    stage = stage if stage in STAGES else 'unknown'
                    count = min(max(int(count), 0), 100000)
                    states[state] = states.get(state, 0) + count
                    stages[stage] = stages.get(stage, 0) + count
                result['jobs'] = {'states': states, 'stages': stages}
                result['pending_publications'] = min(connection.execute('SELECT COUNT(*) FROM storage_publications').fetchone()[0], 100000)
        except (OSError, ValueError, sqlite3.Error):
            result['database_observation'] = 'unavailable_or_busy'
    return result
