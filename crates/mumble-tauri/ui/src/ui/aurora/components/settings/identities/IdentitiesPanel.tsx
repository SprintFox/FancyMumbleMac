import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { deleteProfileData } from "@core/features/settings/profileData";
import { useAppStore } from "@core/store";
import { Button, TextField } from "../../primitives";
import IdentityRow from "./IdentityRow";
import { useIdentities } from "./useIdentities";
import styles from "./Identities.module.css";

const IDENTITY_FILTER = [{ name: "Fancy Mumble Identity", extensions: ["fmid"] }];

export interface IdentitiesPanelProps {
  /** Jumps to the profile section after choosing which identity to edit. */
  onEditProfile: (label: string) => void;
}

/**
 * The client certificates that identify you to servers.
 *
 * One identity per persona: servers recognise a registered user by certificate,
 * so keeping separate ones is how you stay unlinked across communities.
 */
export default function IdentitiesPanel({ onEditProfile }: IdentitiesPanelProps) {
  const { labels, error, setError, refresh } = useIdentities();
  const connectedCertLabel = useAppStore((state) => state.connectedCertLabel);
  const [newLabel, setNewLabel] = useState("");
  const [p12ImportPath, setP12ImportPath] = useState<string | null>(null);
  const [p12ImportPassword, setP12ImportPassword] = useState("");
  const [p12Export, setP12Export] = useState<{ label: string; path: string } | null>(null);
  const [p12ExportPassword, setP12ExportPassword] = useState("");

  const run = (work: Promise<unknown>, after?: () => void) => {
    setError(null);
    void work
      .then(() => {
        after?.();
        refresh();
      })
      .catch((reason) => setError(String(reason)));
  };

  const create = () => {
    const label = newLabel.trim();
    if (!label) return;
    run(invoke("generate_certificate", { label }), () => setNewLabel(""));
  };

  const remove = (label: string) =>
    run(invoke("delete_certificate", { label }).then(() => deleteProfileData(label)));

  const exportIdentity = (label: string) => {
    setError(null);
    void save({ defaultPath: `${label}.fmid`, filters: IDENTITY_FILTER })
      .then((destPath) => (destPath ? invoke("export_certificate", { label, destPath }) : undefined))
      .catch((reason) => setError(String(reason)));
  };

  const importIdentity = () => {
    setError(null);
    void open({ multiple: false, filters: IDENTITY_FILTER })
      .then((selected) => (selected ? invoke("import_certificate", { srcPath: selected }) : undefined))
      .then(refresh)
      .catch((reason) => setError(String(reason)));
  };

  const importMumbleIdentity = async () => {
    setError(null);
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: "Mumble identity (PKCS#12)", extensions: ["p12", "pfx"] }],
      });
      if (selected) {
        setP12ImportPath(selected);
        setP12ImportPassword("");
      }
    } catch (reason) {
      setError(String(reason));
    }
  };

  const confirmImportMumbleIdentity = () => {
    if (!p12ImportPath) return;
    setError(null);
    void invoke("import_mumble_certificate", {
      srcPath: p12ImportPath,
      password: p12ImportPassword,
    })
      .then(() => {
        setP12ImportPath(null);
        setP12ImportPassword("");
        refresh();
      })
      .catch((reason) => setError(String(reason)));
  };

  const exportMumbleIdentity = (label: string) => {
    setError(null);
    void save({
      defaultPath: label + ".p12",
      filters: [{ name: "Mumble identity (PKCS#12)", extensions: ["p12", "pfx"] }],
    })
      .then((destPath) => {
        if (destPath) {
          setP12Export({ label, path: destPath });
          setP12ExportPassword("");
        }
      })
      .catch((reason) => setError(String(reason)));
  };

  const confirmExportMumbleIdentity = () => {
    if (!p12Export) return;
    setError(null);
    void invoke("export_mumble_certificate", {
      label: p12Export.label,
      destPath: p12Export.path,
      password: p12ExportPassword,
    })
      .then(() => {
        setP12Export(null);
        setP12ExportPassword("");
      })
      .catch((reason) => setError(String(reason)));
  };

  return (
    <>
      <p className={styles.intro}>
        Servers recognise you by your certificate, not your name. Keep a separate identity per community to
        stay unlinked between them, and export one to carry it to another device.
      </p>

      {error && <p className={styles.error}>{error}</p>}

      {labels.length === 0 ? (
        <p className={styles.empty}>No identities yet. Create one below.</p>
      ) : (
        labels.map((label) => (
          <IdentityRow
            key={label}
            label={label}
            connected={label === connectedCertLabel}
            onExport={exportIdentity}
            onExportP12={exportMumbleIdentity}
            onDelete={remove}
            onEditProfile={onEditProfile}
          />
        ))
      )}

      <div className={styles.createRow}>
        <TextField
          label="New identity"
          value={newLabel}
          placeholder="e.g. Gaming, Work"
          onChange={(event) => setNewLabel(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") create();
          }}
        />
        <Button variant="primary" onClick={create} disabled={!newLabel.trim()}>
          Create
        </Button>
      </div>

      <div className={styles.footer}>
        <p className={styles.intro}>The .fmid backup contains an unencrypted private key. Use Mumble .p12 for a password-protected transfer.</p>
        <Button onClick={importIdentity}>Import Fancy Mumble .fmid…</Button>
        <Button onClick={importMumbleIdentity}>Import Mumble .p12 / .pfx…</Button>
      </div>
      {p12ImportPath && (
        <div className={styles.createRow}>
          <label htmlFor="aurora-p12-import-password">PKCS#12 password</label>
          <input
            id="aurora-p12-import-password"
            type="password"
            autoComplete="new-password"
            value={p12ImportPassword}
            onChange={(event) => setP12ImportPassword(event.target.value)}
          />
          <Button onClick={confirmImportMumbleIdentity}>Import</Button>
          <Button onClick={() => setP12ImportPath(null)}>Cancel</Button>
        </div>
      )}
      {p12Export && (
        <div className={styles.createRow}>
          <label htmlFor="aurora-p12-export-password">Password for .p12 export (8+ characters)</label>
          <input
            id="aurora-p12-export-password"
            type="password"
            autoComplete="new-password"
            value={p12ExportPassword}
            onChange={(event) => setP12ExportPassword(event.target.value)}
          />
          <Button onClick={confirmExportMumbleIdentity} disabled={p12ExportPassword.length < 8}>Export</Button>
          <Button onClick={() => setP12Export(null)}>Cancel</Button>
        </div>
      )}
    </>
  );
}
