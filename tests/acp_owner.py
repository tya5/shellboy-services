"""Read the pinned Core's serve startup records without admitting Starting as Ready."""


def require_ready(receive):
    record = receive()
    if record is not None and record.get('event') == 'starting':
        instance = record.get('instance_id')
        record = receive()
        assert instance and record is not None and record.get('instance_id') == instance, record
    assert record is not None and record.get('event') == 'ready', record
