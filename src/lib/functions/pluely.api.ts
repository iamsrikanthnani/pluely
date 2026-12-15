// Helper function to check if Pluely API should be used
// Pluely's hosted API is disabled in this fork (it needs a Pluely account). Every AI/STT call goes
// to the user's own provider or a local model.
export async function shouldUsePluelyAPI(): Promise<boolean> {
  return false;
}
