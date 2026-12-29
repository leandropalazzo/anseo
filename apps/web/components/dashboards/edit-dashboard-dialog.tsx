"use client";

import { useState } from "react";

import { BUTTON_PRIMARY, Dialog, ErrorNote, INPUT } from "@/components/dashboards/ui";
import { errorMessage, updateDashboard } from "@/lib/api/dashboards";

interface Target {
  id: string;
  name: string;
  description: string | null;
}

/** Rename a dashboard and edit its description. Only for writers. */
export function EditDashboardDialog({
  dashboard,
  onClose,
  onSaved,
}: {
  /** Null keeps the dialog closed. */
  dashboard: Target | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  return (
    <Dialog open={dashboard !== null} onClose={onClose} title="Edit dashboard" kicker="Citation Intelligence" testId="edit-dialog">
      {dashboard && <EditForm key={dashboard.id} dashboard={dashboard} onClose={onClose} onSaved={onSaved} />}
    </Dialog>
  );
}

function EditForm({
  dashboard,
  onClose,
  onSaved,
}: {
  dashboard: Target;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [name, setName] = useState(dashboard.name);
  const [description, setDescription] = useState(dashboard.description ?? "");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await updateDashboard(dashboard.id, {
        name: name.trim(),
        description: description.trim() || null,
      });
      onSaved();
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };

  return (
    <form
      className="flex flex-col gap-[8px]"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <label className="flex flex-col gap-[2px]">
        Name
        <input className={INPUT} required maxLength={120} value={name} onChange={(e) => setName(e.target.value)} />
      </label>
      <label className="flex flex-col gap-[2px]">
        Description (optional)
        <textarea className={INPUT} maxLength={1000} value={description} onChange={(e) => setDescription(e.target.value)} />
      </label>
      {error && <ErrorNote>{error}</ErrorNote>}
      <button type="submit" className={`${BUTTON_PRIMARY} self-start`} disabled={busy || !name.trim()}>
        Save changes
      </button>
    </form>
  );
}
