/** @type {import('tailwindcss').Config} */
export default {
  darkMode: ['class', '[data-theme="dark"]'],
  content: ['./index.html', './src/**/*.{js,ts,jsx,tsx}'],
  theme: {
    extend: {
      colors: {
        // Deep Space 主题（默认）
        bg: {
          base: '#0a0a14',
          panel: '#12121f',
          card: '#1a1a2e',
          hover: '#22223a',
        },
        border: {
          DEFAULT: '#2a2a44',
          light: '#3a3a5a',
        },
        text: {
          primary: '#e8e8f0',
          secondary: '#9494b8',
          muted: '#6a6a8a',
        },
        accent: {
          DEFAULT: '#7c5cff',
          hover: '#8f72ff',
          dim: 'rgba(124, 92, 255, 0.15)',
        },
        success: '#3ddc97',
        warning: '#ffb84d',
        danger: '#ff5c7c',
        info: '#4dabf7',
      },
      fontFamily: {
        sans: ['Inter', 'system-ui', 'Segoe UI', 'sans-serif'],
        mono: ['JetBrains Mono', 'ui-monospace', 'Consolas', 'monospace'],
      },
      animation: {
        'fade-in': 'fadeIn 0.2s ease-out',
        'slide-up': 'slideUp 0.25s ease-out',
        'pulse-slow': 'pulse 3s ease-in-out infinite',
      },
      keyframes: {
        fadeIn: {
          '0%': { opacity: '0' },
          '100%': { opacity: '1' },
        },
        slideUp: {
          '0%': { opacity: '0', transform: 'translateY(8px)' },
          '100%': { opacity: '1', transform: 'translateY(0)' },
        },
      },
    },
  },
  plugins: [],
}