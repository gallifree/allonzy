import react from '@vitejs/plugin-react'
import vike from 'vike/plugin'
import { defineConfig } from 'vite'

declare const process: { env: Record<string, string | undefined> }

export default defineConfig({
  // set by the Pages workflow: "" on a custom domain, "/<repo>" otherwise
  base: `${process.env.BASE_PATH ?? ''}/`,
  plugins: [react(), vike()],
  // the favicon lives in ../resources
  server: { fs: { allow: ['..'] } },
})
