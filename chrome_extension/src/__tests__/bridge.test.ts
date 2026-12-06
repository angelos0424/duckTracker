import { endpoint } from '../services/ApiService';
import { BridgeClient } from '../services/BridgeClient';
test.each([
  'https://127.0.0.1',
  'http://localhost:8080',
  'http://0.0.0.0',
  'http://example.org',
  'http://127.0.0.1:0',
  'http://127.0.0.1:99999',
  'http://127.0.0.1/extra',
  'http://127.0.0.1/?q',
  'http://user@127.0.0.1',
  'http://127.0.0.1/#fragment',
])('reject endpoint %s', (url) => expect(() => endpoint(url)).toThrow());
test('ignore duplicate/older receipts; 100% progress is not completion', async () => {
  const merge = jest.fn(),
    publish = jest.fn();
  const c = new BridgeClient(
    async () => [],
    merge,
    publish,
    jest.fn(),
    jest.fn(),
  );
  const t = {
    urlId: 'vid',
    attempt: 2,
    revision: 2,
    status: 'downloading',
    percent: 100,
    error: null,
  };
  await c.accept(t, 'binding');
  await c.accept({ ...t, revision: 1, status: 'completed' }, 'binding');
  await c.accept(
    { ...t, attempt: 1, revision: 100, status: 'completed' },
    'binding',
  );
  expect(merge).not.toHaveBeenCalled();
  const end = { ...t, revision: 3, status: 'completed' };
  await c.accept(end, 'binding');
  await c.accept(end, 'binding');
  expect(publish).toHaveBeenCalledTimes(2);
  expect(merge).toHaveBeenCalledTimes(1);
  expect(merge).toHaveBeenCalledWith(['vid']);
  await expect(
    c.accept({ ...t, status: 'invented' }, 'binding'),
  ).rejects.toThrow();
});
