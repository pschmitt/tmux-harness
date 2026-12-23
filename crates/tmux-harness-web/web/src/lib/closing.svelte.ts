/** The conversation whose closing is being asked about; CloseDialog.svelte asks. */
export const closing = $state<{ asked?: { id: string; phase?: string } }>({})
