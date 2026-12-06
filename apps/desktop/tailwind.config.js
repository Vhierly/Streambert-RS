/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        void: "#060709",
        surface: "#101216",
        elevated: "#181b21",
        ink: {
          DEFAULT: "#f5f5f2",
          muted: "#8f95a0",
        },
        brass: {
          DEFAULT: "#e1b866",
          hover: "#ebc87f",
        },
      },
      fontFamily: {
        display: ['"Bricolage Grotesque"', '"Segoe UI"', "system-ui", "sans-serif"],
        sans: ['"Plus Jakarta Sans"', '"Segoe UI"', "system-ui", "sans-serif"],
      },
    },
  },
  plugins: [],
};
