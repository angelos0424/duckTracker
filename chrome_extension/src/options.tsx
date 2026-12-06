import React, { useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { pair, session, unpair } from './services/ApiService';
function Options() {
  const [base, setBase] = useState('http://127.0.0.1:8080'),
    [code, setCode] = useState(''),
    [status, setStatus] = useState('Not paired'),
    [busy, setBusy] = useState(false);
  useEffect(() => {
    void session().then((s) => {
      if (s) {
        setBase(s.endpoint);
        setStatus('Paired with ' + s.endpoint);
      }
    });
  }, []);
  const submit = async (connect: boolean) => {
    setBusy(true);
    try {
      if (connect) {
        await pair(base, code);
        setStatus('Paired with ' + base);
      } else {
        await unpair();
        setStatus('Disconnected');
      }
    } catch {
      setStatus(
        connect
          ? 'Pairing failed: check the endpoint, extension ID and code.'
          : 'Local credential forgotten. Revoke access on the desktop.',
      );
    } finally {
      setCode('');
      setBusy(false);
    }
  };
  return (
    <main>
      <h1>Pair duckTracker desktop</h1>
      <p>
        Approve this extension ID on the desktop:{' '}
        <code>{chrome.runtime.id}</code>
      </p>
      <label>
        Desktop endpoint{' '}
        <input value={base} onChange={(e) => setBase(e.target.value)} />
      </label>
      <label>
        One-time pairing code{' '}
        <input
          type="password"
          autoComplete="off"
          value={code}
          onChange={(e) => setCode(e.target.value)}
        />
      </label>
      <button disabled={busy} onClick={() => void submit(true)}>
        Pair
      </button>
      <button disabled={busy} onClick={() => void submit(false)}>
        Disconnect
      </button>
      <p role="status">{status}</p>
    </main>
  );
}
createRoot(document.getElementById('root')!).render(<Options />);
