import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import App from './App.tsx'
import { toast } from '#components/ui/toast'

// Restore the customer's saved theme before the first render.
const savedTheme = window.localStorage.getItem('theme')
document.documentElement.classList.toggle('dark', savedTheme === 'dark')

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
    <toast.Toaster />
  </StrictMode>,
)
