"""Bounded, fixed-vocabulary IO observations; no SDK import is needed to validate."""
import json

OPERATIONS = frozenset(('metadata_query','resource_read','admission','worker_metadata','worker_input',
                        'publication','maintenance','cancellation','suggestion_execution'))
PHASES = frozenset(('executing','async_wait','metadata_lock','metadata_sql','metadata_commit',
                   'local_read','local_write','local_sync','remote_admission','remote_wait','unknown'))
MAX_ACTIVE = 289
MAX_RESOURCE_BYTES = 16384


def bounded_int(value, maximum):
    return type(value) is int and 0 <= value <= maximum


def counts(value, vocabulary):
    return (isinstance(value, dict) and set(value) <= vocabulary
            and all(type(n) is int and 1 <= n <= MAX_ACTIVE for n in value.values()))


def io_snapshot(value):
    legacy = {'accepting','in_flight','pending_cancellations','operation_failures','cancellation_failures','operations'}
    if not isinstance(value, dict) or not legacy <= set(value):
        return False
    versioned = set(value) == legacy | {'schema_version','activity'} and type(value['schema_version']) is int and value['schema_version'] == 2
    if set(value) != legacy and not versioned:
        return False
    if type(value['accepting']) is not bool or not bounded_int(value['in_flight'],MAX_ACTIVE) or not bounded_int(value['pending_cancellations'],64):
        return False
    if not all(bounded_int(value[key],2**64-1) for key in ('operation_failures','cancellation_failures')):
        return False
    operations = value['operations']
    if not counts(operations,OPERATIONS) or sum(operations.values()) != value['in_flight']:
        return False
    if not versioned:
        return True
    activity = value['activity']
    if not isinstance(activity,dict) or set(activity) != {'queued','executing','oldest_queued_ms','oldest_executing_ms','phases'}:
        return False
    queued, executing = activity['queued'], activity['executing']
    if not counts(queued,OPERATIONS) or not counts(executing,OPERATIONS) or not counts(activity['phases'],PHASES):
        return False
    for name in ('queued','executing'):
        ages = activity['oldest_'+name+'_ms']
        if not isinstance(ages,dict) or set(ages) != set(activity[name]) or not all(bounded_int(n,2**64-1) for n in ages.values()):
            return False
    if set(queued) | set(executing) != set(operations):
        return False
    return (all(queued.get(key,0)+executing.get(key,0) == count for key,count in operations.items())
            and sum(activity['phases'].values()) == sum(executing.values()))


def io_resource(value):
    return (isinstance(value,dict) and set(value) == {'schema_version','scope','available','io'}
            and type(value['schema_version']) is int and value['schema_version'] == 1
            and value['scope'] == 'stdio_operator' and type(value['available']) is bool
            and (io_snapshot(value['io']) if value['available'] else value['io'] is None))


def unique_object(pairs):
    result = {}
    for key,value in pairs:
        if key in result:
            raise ValueError('INVALID_IO_DIAGNOSTIC')
        result[key] = value
    return result


async def read_io_diagnostics(client):
    """Read once on the existing session; the caller discovers capability first."""
    response = await client.read_resource('lomcp://diagnostics/io')
    contents = getattr(response,'contents',None)
    if not isinstance(contents,list) or len(contents) != 1:
        raise ValueError('INVALID_IO_DIAGNOSTIC')
    text = getattr(contents[0],'text',None)
    try:
        if not isinstance(text,str) or len(text.encode()) > MAX_RESOURCE_BYTES:
            raise ValueError('INVALID_IO_DIAGNOSTIC')
        value = json.loads(text,object_pairs_hook=unique_object)
        if not io_resource(value):
            raise ValueError('INVALID_IO_DIAGNOSTIC')
    except (ValueError,UnicodeError,RecursionError):
        raise ValueError('INVALID_IO_DIAGNOSTIC') from None
    return value
