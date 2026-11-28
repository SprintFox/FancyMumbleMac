import { useState, useCallback } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { save, open } from "@tauri-apps/plugin-dialog";
import { deleteProfileData } from "@core/features/settings/profileData";
import styles from "./SettingsPage.module.css";
import { RecoveryPhraseSection } from "./RecoveryPhraseSection";
import panelStyles from "./IdentitiesPanel.module.css";
import { registerSettings } from "@core/features/settings/settingsSearchRegistry";

registerSettings("identities").add("identities.createNew", ["certificate", "key", "identity"]);

export function IdentitiesPanel({
  identities,
  connectedCertLabel,
  onRefresh,
  onEditProfile,
  isExpert,
}: Readonly<{
  identities: string[];
  connectedCertLabel: string | null;
  onRefresh: () => void;
  onEditProfile: (label: string) => void;
  isExpert: boolean;
}>) {
  const [newLabel, setNewLabel] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [p12ImportPath, setP12ImportPath] = useState<string | null>(null);
  const [p12ImportPassword, setP12ImportPassword] = useState("");
  const [p12Export, setP12Export] = useState<{ label: string; path: string } | null>(null);
  const [p12ExportPassword, setP12ExportPassword] = useState("");
  const { t } = useTranslation(["settings", "common"]);

  const handleCreate = useCallback(async () => {
    const label = newLabel.trim();
    if (!label) return;
    setError(null);
    try {
      await invoke("generate_certificate", { label });
      setNewLabel("");
      onRefresh();
    } catch (e) {
      setError(String(e));
    }
  }, [newLabel, onRefresh]);

  const handleDelete = useCallback(
    async (label: string) => {
      setError(null);
      try {
        await invoke("delete_certificate", { label });
        await deleteProfileData(label);
        setConfirmDelete(null);
        onRefresh();
      } catch (e) {
        setError(String(e));
      }
    },
    [onRefresh],
  );

  const handleExport = useCallback(async (label: string) => {
    setError(null);
    try {
      const destPath = await save({
        defaultPath: `${label}.fmid`,
        filters: [{ name: "Fancy Mumble Identity", extensions: ["fmid"] }],
      });
      if (!destPath) return;
      await invoke("export_certificate", { label, destPath });
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const handleImport = useCallback(async () => {
    setError(null);
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: "Fancy Mumble Identity", extensions: ["fmid"] }],
      });
      if (!selected) return;
      await invoke("import_certificate", { srcPath: selected });
      onRefresh();
    } catch (e) {
      setError(String(e));
    }
  }, [onRefresh]);

  const handleImportP12 = useCallback(async () => {
    if (!p12ImportPath) return;
    setError(null);
    try {
      await invoke("import_mumble_certificate", {
        srcPath: p12ImportPath,
        password: p12ImportPassword,
      });
      setP12ImportPath(null);
      setP12ImportPassword("");
      onRefresh();
    } catch (e) {
      setError(String(e));
    }
  }, [p12ImportPath, p12ImportPassword, onRefresh]);

  const beginExportP12 = useCallback(async (label: string) => {
    setError(null);
    try {
      const destPath = await save({
        defaultPath: `${label}.p12`,
        filters: [{ name: "Mumble identity (PKCS#12)", extensions: ["p12", "pfx"] }],
      });
      if (!destPath) return;
      setP12Export({ label, path: destPath });
      setP12ExportPassword("");
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const handleExportP12 = useCallback(async () => {
    if (!p12Export) return;
    setError(null);
    try {
      await invoke("export_mumble_certificate", {
        label: p12Export.label,
        destPath: p12Export.path,
        password: p12ExportPassword,
      });
      setP12Export(null);
      setP12ExportPassword("");
    } catch (e) {
      setError(String(e));
    }
  }, [p12Export, p12ExportPassword]);

  return (
    <>
      <h2 className={styles.panelTitle}>{t("identities.panelTitle")}</h2>

      <section className={styles.section}>
        <p className={styles.fieldHint}>{t("identities.description")}</p>

        {error && <p className={styles.error}>{error}</p>}

        {identities.length === 0 ? (
          <p className={styles.fieldHint} style={{ fontStyle: "italic" }}>
            {t("identities.noIdentities")}
          </p>
        ) : (
          <ul className={panelStyles.identityList}>
            {identities.map((label) => (
              <li
                key={label}
                className={`${panelStyles.identityItem}${label === connectedCertLabel ? ` ${panelStyles.identityItemActive}` : ""}`}
              >
                <span className={panelStyles.identityLabel}>
                  {label}
                  {label === connectedCertLabel && (
                    <span className={panelStyles.identityActiveBadge}>{t("identities.connectedBadge")}</span>
                  )}
                </span>

                <div className={panelStyles.identityActions}>
                  {isExpert && (
                    <button
                      type="button"
                      className={panelStyles.identityEditBtn}
                      onClick={() => onEditProfile(label)}
                    >
                      {t("identities.editProfile")}
                    </button>
                  )}
                  <button type="button" className={styles.ghostBtn} onClick={() => handleExport(label)}>
                    {t("identities.export")}
                  </button>
                  <button type="button" className={styles.ghostBtn} onClick={() => beginExportP12(label)}>
                    {t("identities.exportP12")}
                  </button>

                  {confirmDelete === label ? (
                    <div className={styles.confirmBtns}>
                      <button type="button" className={styles.dangerBtn} onClick={() => handleDelete(label)}>
                        {t("identities.confirmDelete")}
                      </button>
                      <button
                        type="button"
                        className={styles.ghostBtn}
                        onClick={() => setConfirmDelete(null)}
                      >
                        {t("common:actions.cancel")}
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      className={styles.dangerBtn}
                      onClick={() => setConfirmDelete(label)}
                    >
                      {t("identities.delete")}
                    </button>
                  )}
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>

      <RecoveryPhraseSection identities={identities} preferred={connectedCertLabel} />

      <section className={styles.section}>
        <h3 className={styles.sectionTitle}>{t("identities.createNew")}</h3>
        <div className={panelStyles.identityCreateRow}>
          <input
            type="text"
            className={`${styles.input} ${panelStyles.identityCreateRowInput}`}
            value={newLabel}
            onChange={(e) => setNewLabel(e.target.value)}
            placeholder={t("identities.createPlaceholder")}
            onKeyDown={(e) => {
              if (e.key === "Enter") handleCreate();
            }}
          />
          <button
            type="button"
            className={styles.ghostBtn}
            onClick={handleCreate}
            disabled={!newLabel.trim()}
          >
            {t("identities.createBtn")}
          </button>
        </div>
      </section>

      <section className={styles.section}>
        <p className={styles.fieldHint}>{t("identities.fmidWarning")}</p>
        <button type="button" className={styles.ghostBtn} onClick={handleImport}>
          {t("identities.importBtn")}
        </button>
        <button
          type="button"
          className={styles.ghostBtn}
          onClick={async () => {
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
            } catch (e) {
              setError(String(e));
            }
          }}
        >
          {t("identities.importP12")}
        </button>
        {p12ImportPath && (
          <div className={panelStyles.identityCreateRow}>
            <label htmlFor="mumble-p12-import-password">{t("identities.p12Password")}</label>
            <input
              id="mumble-p12-import-password"
              type="password"
              autoComplete="new-password"
              className={styles.input}
              value={p12ImportPassword}
              onChange={(e) => setP12ImportPassword(e.target.value)}
            />
            <button type="button" className={styles.ghostBtn} onClick={handleImportP12}>
              {t("identities.importP12")}
            </button>
            <button type="button" className={styles.ghostBtn} onClick={() => setP12ImportPath(null)}>
              {t("common:actions.cancel")}
            </button>
          </div>
        )}
        {p12Export && (
          <div className={panelStyles.identityCreateRow}>
            <label htmlFor="mumble-p12-export-password">{t("identities.p12ExportPassword")}</label>
            <input
              id="mumble-p12-export-password"
              type="password"
              autoComplete="new-password"
              className={styles.input}
              value={p12ExportPassword}
              onChange={(e) => setP12ExportPassword(e.target.value)}
            />
            <button type="button" className={styles.ghostBtn} onClick={handleExportP12} disabled={p12ExportPassword.length < 8}>
              {t("identities.exportP12")}
            </button>
            <button type="button" className={styles.ghostBtn} onClick={() => setP12Export(null)}>
              {t("common:actions.cancel")}
            </button>
          </div>
        )}
      </section>
    </>
  );
}
